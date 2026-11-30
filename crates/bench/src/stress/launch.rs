//! `stress launch` and `stress stop`: start an app build against a fixture
//! that `stress run` holds, and stop it again.
//!
//! The app starts through Launch Services from a disposable bundle with its
//! own bundle identifier, so the system gives it a window as it would a
//! person's app, while it shares nothing with an installed copy. The bundle
//! runs the given executable in an environment of only the fixture's
//! variables, with the fixture's library. The launch records the
//! executable's SHA-256 and the commit it was built from, and snapshots the
//! account's own app locations so that `stop` can show nothing was written
//! there.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::host;
use crate::options::Options;

const BUNDLE: &str = "Agent Interface Stress.app";

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn sha256(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn git(checkout: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The commit `app` was built from and whether its checkout had changes:
/// the checkout is the directory above the build's `target`.
fn provenance(
    app: &Path,
    commit: Option<String>,
) -> (Option<String>, Option<bool>, Option<PathBuf>) {
    let checkout = app
        .ancestors()
        .find(|directory| directory.file_name().is_some_and(|name| name == "target"))
        .and_then(Path::parent)
        .map(Path::to_owned);
    let found = checkout
        .as_deref()
        .and_then(|checkout| git(checkout, &["rev-parse", "HEAD"]));
    let dirty = checkout
        .as_deref()
        .and_then(|checkout| git(checkout, &["status", "--porcelain", "--untracked-files=no"]))
        .map(|status| !status.is_empty());
    (commit.or(found), dirty, checkout)
}

/// The account's own locations an app could write to, outside the fixture.
fn outside(bundle_id: &str) -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let uid = fs::metadata(&home)
        .map(|metadata| std::os::unix::fs::MetadataExt::uid(&metadata))
        .unwrap_or(0);
    let mut paths: Vec<PathBuf> = [
        "Library/Application Support/Agent Interface",
        "Library/Application Support/agent-interface",
        "Library/Logs/Agent Interface",
        ".config/agent-interface",
        ".local/share/agent-interface",
        ".local/state/agent-interface",
    ]
    .iter()
    .map(|path| home.join(path))
    .collect();
    for path in [
        format!("Library/Preferences/{bundle_id}.plist"),
        format!("Library/Saved Application State/{bundle_id}.savedState"),
        format!("Library/Caches/{bundle_id}"),
        format!("Library/WebKit/{bundle_id}"),
        format!("Library/HTTPStorages/{bundle_id}"),
    ] {
        paths.push(home.join(path));
    }
    paths.push(PathBuf::from(format!("/tmp/agent-interface-{uid}")));
    paths.push(PathBuf::from(format!("/tmp/tmux-{uid}")));
    paths
}

/// What each path holds now: absent, or its entry names and modified time.
fn snapshot(paths: &[PathBuf]) -> BTreeMap<String, Value> {
    paths
        .iter()
        .map(|path| {
            let state = match fs::symlink_metadata(path) {
                Err(_) => Value::Null,
                Ok(metadata) => {
                    let modified = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|time| time.as_nanos().to_string());
                    let mut entries: Vec<String> = fs::read_dir(path)
                        .map(|entries| {
                            entries
                                .filter_map(Result::ok)
                                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                                .collect()
                        })
                        .unwrap_or_default();
                    entries.sort();
                    json!({"modified_ns": modified, "entries": entries})
                }
            };
            (path.to_string_lossy().into_owned(), state)
        })
        .collect()
}

/// The paths whose state differs between two snapshots.
fn changed(before: &BTreeMap<String, Value>, after: &BTreeMap<String, Value>) -> Vec<String> {
    after
        .iter()
        .filter(|(path, state)| before.get(*path) != Some(state))
        .map(|(path, _)| path.clone())
        .collect()
}

/// Single-quotes `text` for a shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The bundle's property list.
fn info_plist(bundle_id: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n\
         <key>CFBundleIdentifier</key><string>{bundle_id}</string>\n\
         <key>CFBundleName</key><string>Agent Interface Stress</string>\n\
         <key>CFBundleExecutable</key><string>launch</string>\n\
         <key>CFBundlePackageType</key><string>APPL</string>\n\
         <key>CFBundleShortVersionString</key><string>0</string>\n\
         <key>NSHighResolutionCapable</key><true/>\n\
         </dict></plist>\n"
    )
}

/// An app build, checked before anything starts.
struct Build {
    app: PathBuf,
    sha: String,
    /// The commit the app was built from, as given.
    commit: Option<String>,
    /// The checkout's commit and state at launch, which may differ.
    head: Option<String>,
    dirty: Option<bool>,
    checkout: Option<PathBuf>,
}

/// `stress launch --root DIR --app PATH`: creates DIR, starts `stress guard`
/// on it as a child, waits for the run's manifest, starts the app, and then
/// supervises: if the guard ends, falls silent or reports a crossed limit,
/// it stops every registered tmux server and the app. A clean stop (a
/// `stop` file, the run's `stop.json` or an interrupt) stops them in the
/// same order.
pub fn launch(options: &Options) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::status::{self, Watch};

    let root = PathBuf::from(options.required("root")?);
    if !root.is_absolute() {
        return Err("--root must be an absolute path".into());
    }
    // Without `--app`, it supervises the guard alone and starts no app.
    let build = match options.required("app") {
        Err(_) => None,
        Ok(app) => {
            let app = PathBuf::from(app)
                .canonicalize()
                .map_err(|error| format!("--app: {error}"))?;
            let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
            if app.starts_with("/Applications") || app.starts_with(home.join("Applications")) {
                return Err("--app must be a build, not an installed app".into());
            }
            // A checkout's current commit need not be the one a binary was
            // built from, so the commit is given; the checkout is context.
            let commit = options
                .required("commit")
                .map_err(|_| "--commit, the commit the app was built from, is required with --app")?
                .to_owned();
            let (head, dirty, checkout) = provenance(&app, None);
            Some(Build {
                sha: sha256(&app)?,
                app,
                commit: Some(commit),
                head,
                dirty,
                checkout,
            })
        }
    };
    let wait = Duration::from_secs_f64(options.get("wait-s", 900.0)?);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .map_err(|error| format!("--root {} must be new: {error}", root.display()))?;
    let interrupted = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&interrupted))
            .map_err(|error| error.to_string())?;
    }
    let mut guard = spawn_guard(&root, options, build.is_some())?;
    // What a person or tool driving the run needs to check what guards it.
    let bench = std::env::current_exe().map_err(|error| error.to_string())?;
    let (bench_commit, bench_dirty, _) = provenance(&bench, None);
    let supervisor = json!({
        "supervisor_pid": std::process::id(),
        "guard_pid": guard.id(),
        "root": root,
        "status": root.join(status::FILE),
        "servers": root.join(status::SERVERS),
        "bench": bench,
        "bench_sha256": sha256(&bench)?,
        "bench_commit": bench_commit,
        "bench_dirty": bench_dirty,
    });
    fs::write(root.join("supervisor.json"), format!("{supervisor:#}\n"))
        .map_err(|error| error.to_string())?;
    println!("{supervisor}");
    let started = Instant::now();
    let mut app_started = false;
    let mut waiting_for_builds = false;
    loop {
        if interrupted.load(Ordering::Relaxed) && !root.join(status::STOP).exists() {
            let _ = fs::write(root.join(status::STOP), "");
        }
        let stop_asked = root.join(status::STOP).exists() || root.join("stop.json").exists();
        let exited = guard.try_wait().ok().flatten().map(|exit| exit.success());
        let mut reading = status::fresh(&root, host::monotonic_ns(), status::STALE);
        // The guard writes its first status a moment after it starts.
        if reading.is_err() && exited.is_none() && started.elapsed() < Duration::from_secs(3) {
            reading = Ok(json!({"state": "ok"}));
        }
        let failure = match status::watch(exited, reading, stop_asked) {
            Watch::Continue => None,
            Watch::Clean => {
                status::tear_down(&root, "a clean stop");
                let _ = guard.wait();
                return Ok(());
            }
            Watch::TearDown(reason) => Some(reason),
        };
        let failure = failure.or_else(|| {
            let Some(build) = &build else {
                return None;
            };
            if app_started || !root.join("manifest.json").exists() {
                (!app_started && started.elapsed() > wait)
                    .then(|| format!("no manifest within {} s", wait.as_secs()))
            } else if let Some(builds) = running_builds(&root) {
                // The app starts only once no large build competes with it.
                if !waiting_for_builds {
                    eprintln!("waiting for {builds} build processes to finish");
                    waiting_for_builds = true;
                }
                (started.elapsed() > wait)
                    .then(|| format!("a build was still running after {} s", wait.as_secs()))
            } else {
                match start_app(&root, options, build) {
                    Ok(()) => {
                        app_started = true;
                        None
                    }
                    Err(error) => Some(format!("the app did not start: {error}")),
                }
            }
        });
        if let Some(reason) = failure {
            let _ = guard.kill();
            let _ = guard.wait();
            status::tear_down(&root, &format!("supervisor: {reason}"));
            return Err(reason);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The build processes the guard last counted, unless there are none.
fn running_builds(root: &Path) -> Option<u64> {
    let status = super::status::fresh(root, host::monotonic_ns(), super::status::STALE).ok();
    // An unknown count counts as a build.
    let builds = status
        .and_then(|status| status["builds"].as_u64())
        .unwrap_or(1);
    (builds > 0).then_some(builds)
}

/// Starts `stress guard` on `root` with the limits given to `launch`.
/// A run with the app has a lower memory floor by default, since starting
/// the app itself takes memory, often in file cache that frees on demand.
const APP_MEMORY_FLOOR_MIB: &str = "1536";

fn spawn_guard(root: &Path, options: &Options, app: bool) -> Result<std::process::Child, String> {
    let mut command = Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    command.args(["stress", "guard", "--root"]).arg(root);
    if app && options.required("memory-floor-mib").is_err() {
        command.args(["--memory-floor-mib", APP_MEMORY_FLOOR_MIB]);
    }
    for name in [
        "run",
        "pty-reserve",
        "memory-floor-mib",
        "swap-growth-mib",
        "disk-floor-gib",
        "memory-pressure-max",
        "every-ms",
    ] {
        if let Ok(value) = options.required(name) {
            command.arg(format!("--{name}")).arg(value);
        }
    }
    let log = fs::File::create(root.join("guard.log")).map_err(|error| error.to_string())?;
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|error| format!("cannot start the guard: {error}"))
}

/// Starts the app against the fixture in `root` through a disposable bundle,
/// once the run's manifest exists, and records it in `app.json`.
fn start_app(root: &Path, options: &Options, build: &Build) -> Result<(), String> {
    let observe = options.get("observe", "no".to_owned())? == "yes";
    let Build {
        app,
        sha,
        commit,
        head,
        dirty,
        checkout,
    } = build;
    let manifest = read_json(&root.join("manifest.json"))?;
    let run: String = manifest["run"].as_str().unwrap_or("stress").to_owned();
    let suffix: String = run
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let bundle_id = format!("dev.agent-interface.stress.{suffix}");
    let watched = outside(&bundle_id);
    let before = snapshot(&watched);

    // The bundle: a property list and a script that records its own process
    // ID, which `exec` keeps, and runs the app with only these variables.
    let bundle = root.join(BUNDLE);
    let contents = bundle.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).map_err(|error| error.to_string())?;
    fs::write(contents.join("Info.plist"), info_plist(&bundle_id))
        .map_err(|error| error.to_string())?;
    let mut variables: Vec<String> = manifest["app_environment"]
        .as_object()
        .ok_or("the manifest has no app_environment")?
        .iter()
        .map(|(name, value)| format!("{name}={}", value.as_str().unwrap_or_default()))
        .collect();
    for name in ["USER", "LOGNAME"] {
        if let Ok(value) = std::env::var(name) {
            variables.push(format!("{name}={value}"));
        }
    }
    if observe {
        variables.push(format!(
            "AGENT_INTERFACE_OBSERVE={}",
            root.join("o").display()
        ));
    }
    let pid_file = root.join("app.pid");
    let script = format!(
        "#!/bin/sh\necho $$ > {}\nexec /usr/bin/env -i {} {} --data-dir {} > {} 2>&1\n",
        quote(&pid_file.to_string_lossy()),
        variables
            .iter()
            .map(|variable| quote(variable))
            .collect::<Vec<_>>()
            .join(" "),
        quote(&app.to_string_lossy()),
        quote(
            manifest["library"]
                .as_str()
                .ok_or("the manifest has no library")?
        ),
        quote(&root.join("app.log").to_string_lossy()),
    );
    let launcher = contents.join("MacOS/launch");
    fs::write(&launcher, script).map_err(|error| error.to_string())?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;

    let launched = host::monotonic_ns();
    let status = Command::new("/usr/bin/open")
        // In the background, so the app never takes focus from a person
        // working on the machine.
        .args(["-g", "-n", "-F"])
        .arg(&bundle)
        .status()
        .map_err(|error| format!("cannot run open: {error}"))?;
    if !status.success() {
        return Err(format!("open failed: {status}"));
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let pid = loop {
        if let Some(pid) = fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            && host::executable(pid).is_some_and(|path| &path == app)
        {
            break pid;
        }
        if Instant::now() > deadline {
            return Err("the app did not start within 20 s; see app.log".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let record = json!({
        "run": run,
        "pid": pid,
        "app": app,
        "sha256": sha,
        "commit": commit,
        "checkout": checkout,
        "checkout_head": head,
        "checkout_dirty": dirty,
        "bundle": bundle,
        "bundle_id": bundle_id,
        "observe": observe,
        "observe_socket": observe.then(|| root.join("o/observe.sock")),
        "launched_monotonic_s": launched as f64 / 1e9,
        "outside_before": before,
    });
    fs::write(root.join("app.json"), format!("{record:#}\n")).map_err(|error| error.to_string())?;
    println!(
        "{}",
        json!({"pid": pid, "sha256": record["sha256"], "commit": record["commit"], "checkout_dirty": dirty, "observe_socket": record["observe_socket"]})
    );
    Ok(())
}

/// Sends `signal` to `pid` with the `kill` program, so this needs no unsafe
/// code.
fn kill(signal: &str, pid: u32) -> bool {
    Command::new("kill")
        .args([signal, &pid.to_string()])
        .status()
        .is_ok_and(|status| status.success())
}

/// `stress stop --root DIR`: a clean stop. Every registered tmux server
/// stops, then the app, as [`stop_app`] stops it, and the run and its guard
/// end.
pub fn stop(options: &Options) -> Result<(), String> {
    let root = PathBuf::from(options.required("root")?);
    // The run, the guard and the supervisor all end on this file.
    fs::write(root.join(super::status::STOP), "").map_err(|error| error.to_string())?;
    let record = super::status::tear_down(&root, "stress stop");
    let outside = read_json(&root.join("app-stop.json"))
        .map(|report| report["outside_changed"].clone())
        .unwrap_or(Value::Null);
    println!(
        "{}",
        json!({"servers": record["servers"], "app": record["app"], "outside_changed": outside})
    );
    Ok(())
}

/// Stops the app `launch` started in `root`, by its process ID, if that
/// process still runs the same executable; removes the bundle; and records
/// in `app-stop.json` any change outside the fixture, which it returns.
pub fn stop_app(root: &Path) -> Result<Value, String> {
    let record = read_json(&root.join("app.json"))?;
    let pid = record["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or("app.json has no process ID")?;
    let app = PathBuf::from(record["app"].as_str().ok_or("app.json has no app")?);
    let how = match host::executable(pid) {
        None => "already gone",
        Some(path) if path != app => {
            return Err(format!(
                "process {pid} now runs {}, not the app; nothing stopped",
                path.display()
            ));
        }
        Some(_) => {
            kill("-TERM", pid);
            let deadline = Instant::now() + Duration::from_secs(10);
            while host::executable(pid).is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            if host::executable(pid).is_some_and(|path| path == app) {
                kill("-KILL", pid);
                "killed after 10 s"
            } else {
                "terminated"
            }
        }
    };
    let bundle_id = record["bundle_id"].as_str().unwrap_or_default().to_owned();
    if let Some(bundle) = record["bundle"].as_str() {
        let _ = fs::remove_dir_all(bundle);
    }
    let before: BTreeMap<String, Value> =
        serde_json::from_value(record["outside_before"].clone()).unwrap_or_default();
    let after = snapshot(&outside(&bundle_id));
    let changes = changed(&before, &after);
    let report = json!({
        "pid": pid,
        "stopped": how,
        "stopped_monotonic_s": host::monotonic_ns() as f64 / 1e9,
        "outside_changed": changes,
        "outside_after": after,
    });
    fs::write(root.join("app-stop.json"), format!("{report:#}\n"))
        .map_err(|error| error.to_string())?;
    fs::rename(root.join("app.json"), root.join("app-stopped.json"))
        .map_err(|error| error.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_shows_what_changed() {
        let directory = tempfile::tempdir().unwrap();
        let watched = vec![directory.path().join("a"), directory.path().join("b")];
        fs::create_dir(&watched[0]).unwrap();
        let before = snapshot(&watched);
        assert!(changed(&before, &snapshot(&watched)).is_empty());
        fs::write(watched[0].join("new"), "").unwrap();
        fs::create_dir(&watched[1]).unwrap();
        let after = snapshot(&watched);
        assert_eq!(changed(&before, &after).len(), 2);
    }

    #[test]
    fn provenance_finds_the_checkout_above_target() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let app = checkout.join("target/release/agent-interface");
        let (commit, dirty, found) = provenance(&app, None);
        assert_eq!(found.unwrap(), checkout);
        assert!(commit.is_some_and(|commit| commit.len() == 40));
        assert!(dirty.is_some());
        let (given, _, _) = provenance(&app, Some("abc".into()));
        assert_eq!(given.unwrap(), "abc");
    }

    #[test]
    fn the_bundle_has_its_own_identifier() {
        let plist = info_plist("dev.agent-interface.stress.r1");
        assert!(plist.contains("<string>dev.agent-interface.stress.r1</string>"));
        assert!(plist.contains("<key>CFBundleExecutable</key><string>launch</string>"));
    }
}
