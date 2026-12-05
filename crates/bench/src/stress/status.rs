//! `stress guard`, and the status file through which it guards a run.
//!
//! Some places that run the load cannot read the host's terminal or memory
//! counts. The guard runs where it can: every quarter second it reads them,
//! checks them against the limits, and replaces `guard-status.json` in the
//! fixture directory. Whatever adds load first checks that file: it must be
//! under a second old, allow load, and leave room for what is added. A
//! status more than two seconds old, or one saying the guard has ended or a
//! limit is crossed, means stop.
//!
//! Each private tmux server of the run is registered under `servers/` with
//! its socket path. When a limit is crossed, the guard stops every
//! registered server, each on its own socket, and the app `stress launch`
//! started, by its exact process ID. Every teardown is appended to
//! `teardowns.jsonl`; the first is also kept as `guard-teardown.json`.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::guard::{Guards, Verdict};
use super::host::{self, Host};
use crate::options::Options;

/// The status file, in the fixture directory.
pub const FILE: &str = "guard-status.json";

/// How old a status may be for load to be added.
pub const FRESH: Duration = Duration::from_secs(1);

/// How old a status may be before everything stops.
pub const STALE: Duration = Duration::from_secs(2);

/// Where each private tmux server of the run is registered, one JSON file
/// per server holding its `socket` path.
pub const SERVERS: &str = "servers";

/// A file in the fixture directory that asks everything to stop.
pub const STOP: &str = "stop";

/// The guard's limits, from the command line.
pub fn limits(options: &Options, start: &Host) -> Result<Guards, String> {
    let mib = |name: &str, default: u64| options.get(name, default).map(|value: u64| value << 20);
    let mut guards = Guards::new(
        options.get("pty-reserve", 100)?,
        mib("memory-floor-mib", 3_072)?,
        mib("swap-growth-mib", 0)?,
        start,
    );
    guards.disk_floor = options.get("disk-floor-gib", 15u64)? << 30;
    guards.pressure_max = options.get("memory-pressure-max", 1)?;
    Ok(guards)
}

/// The host now, with the free disk where `root` is, or would be.
fn read_host(root: &Path) -> Host {
    let mut reading = host::host();
    reading.disk_free_bytes = root
        .ancestors()
        .find(|path| path.exists())
        .and_then(host::disk_free);
    reading
}

/// The app `stress launch` started in `root`, and its own memory: the
/// system's available memory also moves with file cache.
fn app_usage(root: &Path) -> Value {
    let Some(pid) = fs::read_to_string(root.join("app.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|record| record["pid"].as_u64())
        .and_then(|pid| u32::try_from(pid).ok())
    else {
        return Value::Null;
    };
    match host::process(pid) {
        Some(process) => json!({
            "pid": pid,
            "phys_footprint_bytes": process.footprint_bytes,
            "rss_bytes": process.rss_bytes,
            "cpu_s": process.cpu_s,
            "threads": process.threads,
        }),
        None => json!({"pid": pid, "running": false}),
    }
}

/// The status for one reading.
fn status(
    run: &str,
    host: &Host,
    guards: &Guards,
    state: &str,
    reason: Option<&str>,
    servers: &[PathBuf],
    app: Value,
) -> Value {
    let utc = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64());
    json!({
        "monotonic_ns": host.monotonic_ns,
        "unix_s": utc,
        "run": run,
        "state": state,
        "reason": reason,
        "pty_limit": host.pty_limit,
        "ptys_used": host.ptys_used,
        "pty_nodes": host.pty_nodes,
        "ptys_free": host.ptys_free(),
        "pty_reserve": guards.pty_reserve,
        "pty_room": guards.pty_room(host),
        "available_memory_bytes": host.available_memory_bytes,
        "free_memory_bytes": host.free_memory_bytes,
        "memory_floor_bytes": guards.memory_floor,
        "swap_used_bytes": host.swap_used_bytes,
        "swap_baseline_bytes": guards.swap_baseline,
        "swap_growth_bytes": guards.swap_growth,
        "load_average": host.load_average,
        "memory_pressure": host.memory_pressure,
        "builds": host.builds,
        "disk_free_bytes": host.disk_free_bytes,
        "disk_floor_bytes": guards.disk_floor,
        "app": app,
        "servers": servers,
    })
}

/// The state and reason for `verdict`.
fn state(verdict: &Verdict) -> (&'static str, Option<&str>) {
    match verdict {
        Verdict::Room => ("ok", None),
        Verdict::Hold(reason) => ("hold", Some(reason)),
        Verdict::TearDown(reason) => ("violated", Some(reason)),
    }
}

/// Replaces `name` in `directory` in one step, so a reader never sees half
/// of it.
fn replace(directory: &Path, name: &str, value: &Value) -> Result<(), String> {
    let temporary = directory.join(format!("{name}.new"));
    fs::write(&temporary, format!("{value}\n")).map_err(|error| error.to_string())?;
    fs::rename(&temporary, directory.join(name)).map_err(|error| error.to_string())
}

/// The current status, if it is no older than `within` at `now_ns`
/// (`CLOCK_MONOTONIC`).
pub fn fresh(root: &Path, now_ns: u64, within: Duration) -> Result<Value, String> {
    let text = fs::read_to_string(root.join(FILE)).map_err(|_| "no guard status".to_owned())?;
    let status: Value =
        serde_json::from_str(&text).map_err(|_| "an unreadable guard status".to_owned())?;
    let age = now_ns.saturating_sub(status["monotonic_ns"].as_u64().unwrap_or(0));
    if age > within.as_nanos() as u64 {
        return Err(format!("a guard status {} ms old", age / 1_000_000));
    }
    Ok(status)
}

/// Whether the guard allows `adding` more pseudo-terminals now: an error
/// says why everything must stop. `Ok(false)` when it holds the load.
pub fn allows(root: &Path, adding: u64, now_ns: u64) -> Result<bool, String> {
    let status = fresh(root, now_ns, STALE)?;
    // Nothing is added once a stop is asked for.
    if root.join(STOP).exists() || root.join("stop.json").exists() {
        return Ok(false);
    }
    let state = status["state"].as_str();
    if matches!(state, Some("ok" | "hold"))
        && now_ns.saturating_sub(status["monotonic_ns"].as_u64().unwrap_or(0))
            > FRESH.as_nanos() as u64
    {
        return Ok(false);
    }
    match state {
        Some("ok") => Ok(status["pty_room"].as_u64().unwrap_or(0) >= adding),
        Some("hold") => Ok(false),
        _ => Err(format!(
            "the guard is {}: {}",
            state.unwrap_or("unknown"),
            status["reason"].as_str().unwrap_or("no reason given")
        )),
    }
}

/// Registers the private tmux server on `socket` under `root`, so the guard
/// can stop it. Tools that start a server themselves register it first.
pub fn register(root: &Path, socket: &Path, pid: Option<u32>) -> Result<(), String> {
    let directory = root.join(SERVERS);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .map_err(|error| error.to_string())?;
    let name = socket
        .file_name()
        .map_or("server".into(), |name| name.to_string_lossy().into_owned());
    // The private directory and, with the process ID, its start time, so
    // a teardown stops this server and never another given the same ID.
    let tmpdir = private_directory(socket).and_then(|directory| directory.canonicalize().ok());
    let started = pid.and_then(host::started);
    replace(
        &directory,
        &format!("{name}.json"),
        &json!({"socket": socket, "pid": pid, "started": started, "tmpdir": tmpdir}),
    )
}

/// Where the fixture records the private directories it made itself
/// outside the fixture directory, which a registration alone cannot vouch
/// for.
const OWNED: &str = "owned-directories.json";

/// Records `directory`, which the fixture made, as one of the run's own.
pub fn own(root: &Path, directory: &Path) -> Result<(), String> {
    let directory = directory
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let mut owned = owned(root);
    owned.push(directory);
    replace(root, OWNED, &json!(owned))
}

fn owned(root: &Path) -> Vec<PathBuf> {
    fs::read_to_string(root.join(OWNED))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The socket a registration names: `socket`, or `tmpdir` and
/// `socket_name` as `TmuxServer::address` gives them, the socket then being
/// `tmux-UID/NAME` in that directory as tmux places it.
fn socket_of(registration: &Value) -> Option<PathBuf> {
    if let Some(socket) = registration["socket"].as_str() {
        return Some(PathBuf::from(socket));
    }
    let tmpdir = Path::new(registration["tmpdir"].as_str()?);
    let name = registration["socket_name"].as_str()?;
    // A name with a path in it could point outside the directory.
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let tmpdir = tmpdir.canonicalize().unwrap_or_else(|_| tmpdir.to_owned());
    Some(tmpdir.join(format!("tmux-{}", host::uid())).join(name))
}

/// The sockets registered under `root`.
/// A registered server: its socket, and its process ID once known.
struct Registration {
    socket: PathBuf,
    pid: Option<u32>,
    /// When process `pid` started, as [`host::started`] gives it.
    started: Option<u64>,
}

/// The sockets registered under `root`.
fn registered(root: &Path) -> Vec<PathBuf> {
    registrations(root)
        .into_iter()
        .map(|registration| registration.socket)
        .collect()
}

fn registrations(root: &Path) -> Vec<Registration> {
    let mut servers: Vec<Registration> = fs::read_dir(root.join(SERVERS))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "json")
                })
                .filter_map(|entry| fs::read_to_string(entry.path()).ok())
                .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
                .filter_map(|value| {
                    Some(Registration {
                        socket: socket_of(&value)?,
                        pid: value["pid"]
                            .as_u64()
                            .and_then(|pid| u32::try_from(pid).ok()),
                        started: value["started"].as_u64(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    servers.sort_by(|a, b| a.socket.cmp(&b.socket));
    servers
}

/// The app's ordinary shell servers in the run's own private directories.
/// The app under test keeps its shell registry in its `TMUX_TMPDIR`, which
/// the run sets to its server's private directory. Their process IDs are
/// unknown, so one that does not answer `kill-server` is never killed.
fn app_shells(root: &Path) -> Vec<Registration> {
    owned(root)
        .iter()
        .filter_map(|directory| {
            fs::read_dir(directory.join(format!("agent-interface-{}", host::uid()))).ok()
        })
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with("-terminals.sock"))
        })
        .map(|socket| Registration {
            socket,
            pid: None,
            started: None,
        })
        .collect()
}

/// Stops the app's ordinary shell servers in the run's own private
/// directories, each on its own socket, before removing a directory would
/// leave them running without one.
pub fn stop_app_shells(root: &Path) -> Vec<Value> {
    app_shells(root)
        .iter()
        .map(|server| kill_server(server, root))
        .collect()
}

/// The private directory holding `socket` in its `tmux-UID` directory, as
/// tmux lays sockets out.
fn private_directory(socket: &Path) -> Option<&Path> {
    socket.parent()?.parent()
}

/// Why the guard may not stop the server on `socket`, if it may not: it
/// stops only an absolute socket of this user that is no default server,
/// in a private directory of the run: inside `root`, or the one recorded
/// for it (`recorded`) when the test fixtures made that one in `/tmp`.
fn refuse(socket: &Path, root: &Path) -> Option<&'static str> {
    if !socket.is_absolute() {
        return Some("not an absolute path");
    }
    if socket.file_name().is_some_and(|name| name == "default") {
        return Some("a default server");
    }
    // The socket's own directory, with every link resolved, so a link
    // there cannot lead elsewhere.
    let Some(private) = socket
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .and_then(|parent| parent.parent().map(Path::to_owned))
    else {
        return Some("not in a private directory");
    };
    let in_root = root
        .canonicalize()
        .is_ok_and(|root| private.starts_with(root));
    let fixtures = owned(root).contains(&private)
        && private
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("ai-tmux-"))
        && private.parent() == Path::new("/tmp").canonicalize().ok().as_deref();
    if !in_root && !fixtures {
        return Some("outside the run's private directories");
    }
    let metadata = fs::symlink_metadata(socket).ok()?;
    if !metadata.file_type().is_socket() {
        return Some("not a socket");
    }
    (metadata.uid() != host::uid()).then_some("another user's")
}

/// A tmux command on `socket` alone, in its own private directory.
fn tmux_on(socket: &Path) -> Command {
    let mut command = Command::new("tmux");
    command
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env(
            "TMUX_TMPDIR",
            private_directory(socket).unwrap_or(Path::new("/nonexistent")),
        )
        .arg("-S")
        .arg(socket);
    command
}

/// What answers on a socket.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// No server: tmux said so at once.
    NoServer,
    /// A server with this process ID.
    Pid(u32),
    /// Something that did not answer in time.
    Silent,
    /// The question could not be asked or its reply read.
    Failed(String),
}

/// The record for a server `answer` settles without `kill-server`, or none
/// when `kill-server` should run: for the registered server, for a server
/// whose process ID was not yet recorded (`refuse` has already confined it
/// to the run's own directories), or for one that did not answer.
fn settled(answer: &Answer, server: &Registration) -> Option<Value> {
    let socket = &server.socket;
    match answer {
        Answer::NoServer => Some(json!({"socket": socket, "stopped": false, "gone": true})),
        Answer::Failed(reason) => {
            Some(json!({"socket": socket, "stopped": false, "gone": false, "error": reason}))
        }
        Answer::Pid(pid) => {
            let known = server.pid.is_none_or(|registered| {
                registered == *pid
                    && server
                        .started
                        .is_none_or(|started| host::started(*pid) == Some(started))
            });
            (!known).then(|| {
                json!({"socket": socket, "stopped": false, "refused": "another server answers", "answered_pid": pid})
            })
        }
        // kill-server times out too, and then only the recorded process,
        // with its recorded start, may be killed.
        Answer::Silent => None,
    }
}

/// The reply of `display-message -p '#{pid}'`.
fn reply(text: &str) -> Answer {
    text.trim().parse().map_or_else(
        |_| Answer::Failed(format!("an unreadable reply: {:?}", text.trim())),
        Answer::Pid,
    )
}

/// Asks the server on `socket` for its process ID, waiting at most `within`.
fn answering(socket: &Path, within: Duration) -> Answer {
    let mut command = tmux_on(socket);
    command
        .args(["display-message", "-p", "#{pid}"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Answer::Failed(format!("tmux cannot be started: {error}")),
    };
    let deadline = std::time::Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut text = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
                }
                return reply(&text);
            }
            Ok(Some(_)) => return Answer::NoServer,
            Err(error) => return Answer::Failed(format!("tmux could not be waited for: {error}")),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Answer::Silent;
            }
        }
    }
}

/// How long a server may take to say which process it is.
const ANSWER: Duration = Duration::from_secs(2);

/// How long `kill-server` may take before the server is killed by its
/// process ID instead.
const KILL_SERVER: Duration = Duration::from_secs(5);

/// Stops `server` with `kill-server` on its socket alone, in its own
/// private directory. Only if that does not finish in time is the server
/// killed by its process ID, and only if that process started when the
/// registration says, so a later process given the same ID is safe.
fn kill_server(server: &Registration, root: &Path) -> Value {
    let socket = server.socket.as_path();
    if let Some(reason) = refuse(socket, root) {
        return json!({"socket": socket, "stopped": false, "refused": reason});
    }
    if !socket.exists() {
        return json!({"socket": socket, "stopped": false, "gone": true});
    }
    // The server answering on the socket must be the one registered.
    if let Some(record) = settled(&answering(socket, ANSWER), server) {
        return record;
    }
    let mut command = tmux_on(socket);
    command
        .arg("kill-server")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let deadline = std::time::Instant::now() + KILL_SERVER;
    // Whether kill-server succeeded, or None if it ran out of time.
    let finished = match command.spawn() {
        Err(_) => Some(false),
        Ok(mut child) => loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status.success()),
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Err(_) => break Some(false),
            }
        },
    };
    // A server that answered, or that is not running at all (a stale
    // socket fails at once), is never killed by process ID.
    if let Some(stopped) = finished {
        return json!({"socket": socket, "stopped": stopped});
    }
    let killed = server
        .pid
        .filter(|&pid| server.started.is_some() && host::started(pid) == server.started);
    let signalled = killed.is_some_and(|pid| {
        Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success())
    });
    json!({"socket": socket, "stopped": signalled, "timed_out": true, "killed_pid": killed})
}

/// The file whose lock a teardown holds while it runs.
const TEARDOWN_LOCK: &str = "teardown.lock";

/// Stops every registered server and the app's shell servers, each on its
/// own socket, then the app, then any shell server the app started
/// meanwhile, and records why and what happened: appended to `teardowns.jsonl`, and in
/// `guard-teardown.json` if no teardown came first.
pub fn tear_down(root: &Path, reason: &str) -> Value {
    // Published first, before any wait on tmux, so a launcher about to
    // start the app, and every load tool, stop at once.
    let _ = fs::write(root.join(super::launch::ABANDONED), "");
    let _ = fs::write(root.join(STOP), "");
    // One teardown at a time for a run, as the run, its launcher, the guard
    // and stress stop may all tear it down at once: a later one finds the
    // app already stopped and the first record kept, and adds only its own.
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(TEARDOWN_LOCK));
    let _held = lock.as_ref().ok().filter(|file| file.lock().is_ok());
    let mut servers: Vec<Value> = registrations(root)
        .iter()
        .map(|server| kill_server(server, root))
        .collect();
    servers.extend(stop_app_shells(root));
    let app = if root.join("app.json").exists() || root.join("app-pending.json").exists() {
        match super::launch::stop_app(root) {
            Ok(report) => json!({"pid": report["pid"], "stopped": report["stopped"]}),
            Err(error) => json!({"error": error}),
        }
    } else {
        Value::Null
    };
    // A shell starting or restarting while the app ran may have made its
    // server after the first sweep; the app no longer makes any.
    servers.extend(stop_app_shells(root));
    let record = json!({
        "monotonic_ns": host::monotonic_ns(),
        "reason": reason,
        "servers": servers,
        "app": app,
    });
    if let Ok(mut log) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("teardowns.jsonl"))
    {
        let _ = std::io::Write::write_all(&mut log, format!("{record}\n").as_bytes());
    }
    // Created only if absent, in one step, so the first teardown's record
    // wins even when the guard and its supervisor tear down at once.
    if let Ok(mut first) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join("guard-teardown.json"))
    {
        let _ = std::io::Write::write_all(&mut first, format!("{record:#}\n").as_bytes());
    }
    record
}

/// Refuses a `--root` that is not a directory private to this account, as
/// `stress launch` and `stress guard` make it: a stop reads process records
/// there and signals the processes they name.
pub fn private_root(root: &Path) -> Result<(), String> {
    // Without a trailing `/` or `/.`, which would have the check follow a
    // link at the root to where it leads.
    let bare: PathBuf = root.components().collect();
    let info = fs::symlink_metadata(&bare)
        .map_err(|error| format!("--root {}: {error}", root.display()))?;
    if !info.is_dir() || info.uid() != host::uid() || info.mode() & 0o077 != 0 {
        return Err(format!(
            "--root {} is not a private directory of this account",
            root.display()
        ));
    }
    Ok(())
}

/// `stress guard --root DIR`: guards DIR, creating it if needed, until a
/// `stop` file or the run's `stop.json` appears there, or a limit is crossed.
pub fn guard(options: &Options) -> Result<(), String> {
    let root = PathBuf::from(options.required("root")?);
    if !root.is_absolute() {
        return Err("--root must be an absolute path".into());
    }
    let run: String = options.get(
        "run",
        root.file_name()
            .map_or("stress".into(), |name| name.to_string_lossy().into_owned()),
    )?;
    let every = Duration::from_millis(options.get("every-ms", 250)?);
    let start = read_host(&root);
    let mut guards = limits(options, &start)?;
    let refusal = match guards.check(&start) {
        Verdict::Room => None,
        Verdict::Hold(reason) | Verdict::TearDown(reason) => Some(reason),
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)
        .map_err(|error| format!("--root {}: {error}", root.display()))?;
    // `stress stop` acts only on such a directory, so a run is never
    // guarded where it could not be stopped.
    private_root(&root).map_err(|error| format!("{error}; not guarding"))?;
    // A refusal is written as a status too, so whoever waits for one
    // learns at once that this run will not start.
    if let Some(reason) = refusal {
        replace(
            &root,
            FILE,
            &status(
                &run,
                &start,
                &guards,
                "refused",
                Some(&reason),
                &[],
                Value::Null,
            ),
        )?;
        return Err(format!("not guarding: {reason}"));
    }
    loop {
        let host = read_host(&root);
        // While the app runs, the guard yields to any build at once.
        guards.app_run = root.join("app.json").exists() || root.join("app-pending.json").exists();
        let verdict = guards.check(&host);
        let servers = registered(&root);
        let (state, reason) = state(&verdict);
        let written = replace(
            &root,
            FILE,
            &status(
                &run,
                &host,
                &guards,
                state,
                reason,
                &servers,
                app_usage(&root),
            ),
        );
        if let Verdict::TearDown(reason) = &verdict {
            tear_down(&root, reason);
            return Err(format!("tore the run down: {reason}"));
        }
        // A status no one can read guards nothing.
        if let Err(error) = written {
            let reason = format!("the guard status cannot be written: {error}");
            tear_down(&root, &reason);
            return Err(reason);
        }
        if root.join(STOP).exists() || root.join("stop.json").exists() {
            let ended = read_host(&root);
            replace(
                &root,
                FILE,
                &status(
                    &run,
                    &ended,
                    &guards,
                    "exited",
                    Some("the run stopped"),
                    &servers,
                    app_usage(&root),
                ),
            )?;
            return Ok(());
        }
        std::thread::sleep(every);
    }
}

/// What a supervisor does next about its guard.
#[derive(Debug, PartialEq, Eq)]
pub enum Watch {
    Continue,
    /// The run ended as asked: stop the app and end.
    Clean,
    /// Something failed: stop everything now.
    TearDown(String),
}

/// Decides what the supervisor does, from whether its guard process has
/// ended (and whether it succeeded), the guard's status, and whether a stop
/// was asked for. A guard that is missing, silent or failed never means
/// that load may continue.
pub fn watch(guard_exit: Option<bool>, status: Result<Value, String>, stop_asked: bool) -> Watch {
    match guard_exit {
        Some(true) if stop_asked => return Watch::Clean,
        Some(_) => return Watch::TearDown("the guard ended".into()),
        None => {}
    }
    match status {
        Err(reason) => Watch::TearDown(reason),
        Ok(status) => match status["state"].as_str() {
            Some("ok" | "hold") => Watch::Continue,
            Some("exited") if stop_asked => Watch::Clean,
            state => Watch::TearDown(format!(
                "the guard is {}: {}",
                state.unwrap_or("unknown"),
                status["reason"].as_str().unwrap_or("no reason given")
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_test_support::TmuxServer;

    #[test]
    fn a_guard_refuses_a_root_others_can_open() {
        use std::os::unix::fs::PermissionsExt;
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("fixture");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let args = ["--root".to_owned(), root.to_string_lossy().into_owned()];
        let refused = guard(&Options::parse(&args).unwrap()).unwrap_err();
        assert!(refused.contains("not guarding"), "{refused}");
        assert!(!root.join(FILE).exists());
    }

    fn reading(used: u64) -> Host {
        Host {
            monotonic_ns: 5_000_000_000,
            pty_limit: Some(999),
            ptys_used: Some(used),
            pty_nodes: Some(used + 6),
            available_memory_bytes: Some(8 << 30),
            free_memory_bytes: Some(1 << 30),
            swap_used_bytes: Some(1 << 30),
            load_average: Some([1.0, 2.0, 3.0]),
            memory_pressure: Some(1),
            builds: Some(0),
            disk_free_bytes: Some(100 << 30),
        }
    }

    fn write(root: &Path, host: &Host, guards: &mut Guards) {
        let verdict = guards.check(host);
        let (state, reason) = state(&verdict);
        replace(
            root,
            FILE,
            &status("r", host, guards, state, reason, &[], Value::Null),
        )
        .unwrap();
    }

    #[test]
    fn a_fresh_ok_status_allows_what_fits_against_the_larger_count() {
        let root = tempfile::tempdir().unwrap();
        let start = reading(300);
        let mut guards = Guards::new(100, 3 << 30, 0, &start);
        write(root.path(), &start, &mut guards);
        let at = start.monotonic_ns;
        // 999 - (300 + 6) - 100.
        assert_eq!(allows(root.path(), 593, at + 1), Ok(true));
        assert_eq!(allows(root.path(), 594, at + 1), Ok(false));
        // Older than a second: nothing is added; older than two: stop.
        assert_eq!(allows(root.path(), 1, at + 1_500_000_000), Ok(false));
        assert!(allows(root.path(), 1, at + 2_500_000_000).is_err());
        assert!(allows(&root.path().join("absent"), 1, at).is_err());
        // Nothing is added once a stop is asked for.
        fs::write(root.path().join(STOP), "").unwrap();
        assert_eq!(allows(root.path(), 1, at + 1), Ok(false));
    }

    #[test]
    fn a_violation_refuses_load() {
        let root = tempfile::tempdir().unwrap();
        let start = reading(300);
        let mut guards = Guards::new(100, 3 << 30, 0, &start);
        let crossed = reading(950);
        write(root.path(), &crossed, &mut guards);
        let refusal = allows(root.path(), 1, crossed.monotonic_ns).unwrap_err();
        assert!(refusal.contains("below the reserve"), "{refusal}");
    }

    #[test]
    fn the_supervisor_tears_down_on_every_failure_and_only_then() {
        let ok = || Ok(json!({"state": "ok"}));
        assert_eq!(watch(None, ok(), false), Watch::Continue);
        assert_eq!(
            watch(None, Ok(json!({"state": "hold"})), false),
            Watch::Continue
        );
        // The guard killed, or failed.
        assert!(matches!(
            watch(Some(false), ok(), false),
            Watch::TearDown(_)
        ));
        assert!(matches!(watch(Some(false), ok(), true), Watch::TearDown(_)));
        // The guard ended on its own, with no stop asked for.
        assert!(matches!(watch(Some(true), ok(), false), Watch::TearDown(_)));
        // A stale or missing status.
        assert!(matches!(
            watch(None, Err("old".into()), false),
            Watch::TearDown(_)
        ));
        // A violation, or a guard that says it ended unasked.
        assert!(matches!(
            watch(None, Ok(json!({"state": "violated", "reason": "x"})), false),
            Watch::TearDown(_)
        ));
        assert!(matches!(
            watch(None, Ok(json!({"state": "exited"})), false),
            Watch::TearDown(_)
        ));
        // A clean stop.
        assert_eq!(watch(Some(true), ok(), true), Watch::Clean);
        assert_eq!(
            watch(None, Ok(json!({"state": "exited"})), true),
            Watch::Clean
        );
    }

    #[test]
    fn teardown_stops_a_registered_private_server_and_refuses_a_default_one() {
        let root = tempfile::tempdir().unwrap();
        let server = TmuxServer::start().unwrap();
        let (tmpdir, name) = server.address();
        let uid = fs::metadata(tmpdir).unwrap().uid();
        let socket = tmpdir
            .canonicalize()
            .unwrap()
            .join(format!("tmux-{uid}"))
            .join(name);
        let pid: u32 = server
            .run(&["display-message", "-p", "#{pid}"])
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        own(root.path(), tmpdir).unwrap();
        register(root.path(), &socket, Some(pid)).unwrap();
        assert_eq!(registered(root.path()), vec![socket.clone()]);
        let record = tear_down(root.path(), "test");
        assert_eq!(record["servers"][0]["stopped"], true, "{record}");
        assert!(server.run(&["has-session"]).is_err());
        assert!(root.path().join("guard-teardown.json").exists());
        // The markers that stop a pending app and all load came first.
        assert!(root.path().join(super::super::launch::ABANDONED).exists());
        assert!(root.path().join(STOP).exists());
        // A later teardown waits for one under way, then keeps the first
        // record and adds its own.
        let under_way = fs::File::create(root.path().join(TEARDOWN_LOCK)).unwrap();
        under_way.lock().unwrap();
        let later = std::thread::spawn({
            let root = root.path().to_owned();
            move || tear_down(&root, "again")
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        let lines = || {
            fs::read_to_string(root.path().join("teardowns.jsonl"))
                .unwrap()
                .lines()
                .count()
        };
        assert_eq!(lines(), 1);
        drop(under_way);
        later.join().unwrap();
        let first: Value = serde_json::from_str(
            &fs::read_to_string(root.path().join("guard-teardown.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(first["reason"], "test");
        assert_eq!(
            fs::read_to_string(root.path().join("teardowns.jsonl"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        assert_eq!(
            refuse(&socket.with_file_name("default"), root.path()),
            Some("a default server")
        );
        assert_eq!(
            refuse(Path::new("relative"), root.path()),
            Some("not an absolute path")
        );
        // A socket of the same user elsewhere is not the run's.
        let elsewhere = tempfile::tempdir().unwrap();
        let foreign = elsewhere.path().join("tmux-1/s");
        fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(&foreign).unwrap();
        assert_eq!(
            refuse(&foreign, root.path()),
            Some("outside the run's private directories")
        );
        // The other form of registration names the same socket.
        let address = json!({"tmpdir": tmpdir, "socket_name": name});
        assert_eq!(socket_of(&address), Some(socket));
        assert_eq!(
            socket_of(&json!({"tmpdir": "/tmp", "socket_name": "../x"})),
            None
        );
    }

    #[test]
    fn teardown_stops_the_app_s_shell_server_in_the_run_s_directory() {
        let root = tempfile::tempdir().unwrap();
        let server = TmuxServer::start().unwrap();
        let tmpdir = server.address().0.canonicalize().unwrap();
        own(root.path(), &tmpdir).unwrap();
        let registry = tmpdir.join(format!("agent-interface-{}", host::uid()));
        fs::DirBuilder::new().mode(0o700).create(&registry).unwrap();
        let socket = registry.join("0123456789abcdef-terminals.sock");
        let started = tmux_on(&socket)
            .args(["-f", "/dev/null", "new-session", "-d", "sh"])
            .status()
            .unwrap();
        assert!(started.success());
        let record = tear_down(root.path(), "test");
        let running = tmux_on(&socket).arg("has-session").status().unwrap();
        // Stopped here whatever the teardown did, before the directory goes.
        let _ = tmux_on(&socket).arg("kill-server").status();
        assert_eq!(record["servers"][0]["stopped"], true, "{record}");
        assert!(!running.success());
    }

    #[test]
    fn a_server_that_does_not_answer_does_not_stall_the_teardown() {
        let root = tempfile::tempdir().unwrap();
        // A socket in the run that accepts but never answers, as a hung
        // server would.
        let socket = root.path().join("private/tmux-1/hung");
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let _accepting = std::thread::spawn(move || {
            let held: Vec<_> = listener.incoming().take(1).collect();
            std::thread::sleep(Duration::from_secs(30));
            drop(held);
        });
        let started = std::time::Instant::now();
        let hung = Registration {
            socket: socket.clone(),
            // This test process: alive, but recorded with another start, so
            // it is never killed.
            pid: Some(std::process::id()),
            started: Some(1),
        };
        let record = kill_server(&hung, root.path());
        assert!(started.elapsed() < ANSWER + KILL_SERVER + Duration::from_secs(2));
        assert_eq!(record["stopped"], false, "{record}");
        assert_eq!(record["killed_pid"], Value::Null, "{record}");
    }

    #[test]
    fn each_answer_settles_the_teardown_its_own_way() {
        let server = |pid: Option<u32>| Registration {
            socket: PathBuf::from("/s"),
            pid,
            started: None,
        };
        assert_eq!(
            settled(&Answer::NoServer, &server(None)).unwrap()["gone"],
            true
        );
        let failed = settled(&Answer::Failed("x".into()), &server(None)).unwrap();
        assert_eq!(
            (failed["stopped"].clone(), failed["gone"].clone()),
            (json!(false), json!(false))
        );
        assert_eq!(failed["error"], "x");
        // Registered before its process ID was known: stopped on its socket.
        assert_eq!(settled(&Answer::Pid(7), &server(None)), None);
        assert_eq!(settled(&Answer::Pid(7), &server(Some(7))), None);
        assert!(settled(&Answer::Pid(8), &server(Some(7))).is_some());
        assert_eq!(settled(&Answer::Silent, &server(None)), None);
        assert_eq!(reply("123\n"), Answer::Pid(123));
        assert!(matches!(reply("not a pid"), Answer::Failed(_)));
    }

    #[test]
    fn a_server_registered_before_its_process_id_is_still_stopped() {
        let root = tempfile::tempdir().unwrap();
        let server = TmuxServer::start().unwrap();
        let (tmpdir, name) = server.address();
        let uid = fs::metadata(tmpdir).unwrap().uid();
        let socket = tmpdir
            .canonicalize()
            .unwrap()
            .join(format!("tmux-{uid}"))
            .join(name);
        own(root.path(), tmpdir).unwrap();
        register(root.path(), &socket, None).unwrap();
        let record = tear_down(root.path(), "test");
        assert_eq!(record["servers"][0]["stopped"], true, "{record}");
        assert!(server.run(&["has-session"]).is_err());
    }

    #[test]
    fn a_stale_socket_is_never_killed_by_process_id() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("private/tmux-1/stale");
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        // A socket file with no server behind it.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        let me = std::process::id();
        let stale = Registration {
            socket,
            pid: Some(me),
            started: host::started(me),
        };
        let record = kill_server(&stale, root.path());
        assert_eq!(record["stopped"], false, "{record}");
        assert!(record.get("killed_pid").is_none(), "{record}");
    }

    #[test]
    fn another_fixture_directory_in_tmp_is_not_the_run_s() {
        let root = tempfile::tempdir().unwrap();
        let server = TmuxServer::start().unwrap();
        let (tmpdir, name) = server.address();
        let uid = fs::metadata(tmpdir).unwrap().uid();
        let socket = tmpdir
            .canonicalize()
            .unwrap()
            .join(format!("tmux-{uid}"))
            .join(name);
        assert_eq!(
            refuse(&socket, root.path()),
            Some("outside the run's private directories")
        );
        // A registration naming the directory vouches for nothing; the
        // fixture's own record does.
        register(root.path(), &socket, None).unwrap();
        assert!(refuse(&socket, root.path()).is_some());
        own(root.path(), tmpdir).unwrap();
        assert_eq!(refuse(&socket, root.path()), None);
        // Another server's process ID or start does not match.
        let wrong = Registration {
            socket: socket.clone(),
            pid: Some(1),
            started: None,
        };
        let record = kill_server(&wrong, root.path());
        assert_eq!(record["refused"], "another server answers", "{record}");
        assert!(server.run(&["has-session"]).is_ok());
    }
}
