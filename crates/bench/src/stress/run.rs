//! `stress run`: builds the stress load in a fixture directory that
//! `stress guard` keeps, holds it within the guard's limits and samples it,
//! until it is stopped.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use agent_interface_test_support::TmuxServer;
use serde_json::{Value, json};

use super::host;
use super::seed::{self, Kind, Pane};
use super::serve::{self, Profile, Served};
use super::sheets;
use super::status;
use crate::document;
use crate::options::Options;

/// The longest path a Unix socket can have on macOS, less its final byte.
const SOCKET_PATH: usize = 103;

const PROFILE: &str = "5e7e55000438";

/// The run's root, so that an interrupt can stop the app's shell servers.
static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Tears down a stress run: stops the app and its shell servers in the
/// run's private tmux directory, which goes, with their sockets, when the
/// run's server stops.
pub fn tear_down_run(reason: &str) {
    if let Some(root) = ROOT.get() {
        status::tear_down(root, reason);
    }
}

/// Pseudo-terminals a plan cut short by the reserve leaves free above it,
/// so a finished seed never leaves the guard holding new load, the app
/// included.
const PTY_HEADROOM: u64 = 10;

/// The terminal panes a plan may use, given the guard's room above the
/// reserve: less one for the server's own first session, and the headroom.
fn planning_room(pty_room: u64) -> u64 {
    pty_room.saturating_sub(1 + PTY_HEADROOM)
}

/// Options that shape the load, with their defaults.
struct Load {
    workspaces: usize,
    tabs: usize,
    panes: (usize, usize),
    kinds: Vec<Kind>,
    rate: String,
    seed: u64,
    documents: u64,
    document_bytes: usize,
    document_json_blocks: usize,
    document_json_bytes: usize,
    history_limit: usize,
    show_agents: bool,
    agents: usize,
    swarms: usize,
    runs: usize,
    conversation_messages: usize,
    conversation_images: usize,
    sheets: sheets::Spec,
    opencode: Option<PathBuf>,
    opencode_max: usize,
    opencode_every: Duration,
    protocol: u32,
}

impl Load {
    fn from(options: &Options) -> Result<Self, String> {
        let panes: String = options.get("panes", "4-5".to_owned())?;
        let panes = match panes.split_once('-') {
            Some((low, high)) => (parse(low, "panes")?, parse(high, "panes")?),
            None => {
                let count = parse(&panes, "panes")?;
                (count, count)
            }
        };
        if panes.0 == 0 || panes.0 > panes.1 {
            return Err("--panes: give N or LOW-HIGH, at least 1".into());
        }
        let mix: String = options.get(
            "mix",
            "agent,agent,build,log,top,scrollback,shell,shell".to_owned(),
        )?;
        let kinds = mix
            .split(',')
            .map(|name| match name {
                "shell" => Ok(Kind::Shell),
                "agent" => Ok(Kind::Generator(name.to_owned())),
                name if crate::activities::NAMES.contains(&name) => {
                    Ok(Kind::Generator(name.to_owned()))
                }
                other => Err(format!("--mix: cannot use {other:?}")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let workspaces = options.get("workspaces", 5)?;
        let tabs = options.get("tabs", 20)?;
        if workspaces == 0 || tabs == 0 {
            return Err("--workspaces and --tabs must be at least 1".into());
        }
        Ok(Self {
            workspaces,
            tabs,
            panes,
            kinds,
            rate: match options.get("rate", "realistic".to_owned())?.as_str() {
                rate @ ("realistic" | "accelerated") => rate.to_owned(),
                other => return Err(format!("--rate: cannot use {other:?}")),
            },
            seed: options.get("seed", 1)?,
            documents: options.get("documents", (workspaces * tabs) as u64)?,
            document_bytes: options.get("document-bytes", document::DEFAULT_BYTES)?,
            document_json_blocks: options.get("document-json-blocks", 0)?,
            document_json_bytes: options
                .get("document-json-bytes", document::DEFAULT_JSON_BYTES)?,
            history_limit: options.get("history-limit", 100_000)?,
            show_agents: options.flag("show-agents")?,
            agents: options.get("agents", 0)?,
            swarms: options.get("swarms", 0)?,
            runs: options.get("runs", 0)?,
            conversation_messages: options.get("conversation-messages", 0)?,
            conversation_images: options.get("conversation-images", 0)?,
            sheets: sheets::Spec {
                count: options.get("sheets", 0)?,
                case: match options.required("sheet-case") {
                    Err(_) => None,
                    Ok(name) => Some(sheets::Case::parse(name)?),
                },
            },
            opencode: match options.required("opencode") {
                Err(_) => None,
                // A mistyped path would only count failed starts.
                Ok(path) if !Path::new(path).is_file() => {
                    return Err(format!("--opencode: {path} is not a program"));
                }
                Ok(path) => Some(PathBuf::from(path)),
            },
            opencode_max: options.get("opencode-max", usize::MAX)?,
            opencode_every: Duration::from_secs_f64(options.get("opencode-every", 10.0)?),
            protocol: match options.get("protocol", 2)? {
                version @ (1 | 2) => version,
                other => return Err(format!("--protocol: cannot use {other}; give 1 or 2")),
            },
        })
    }
}

fn parse(text: &str, name: &str) -> Result<usize, String> {
    text.parse()
        .map_err(|_| format!("--{name}: cannot use {text:?}"))
}

/// The fixture directory's layout.
struct Root(PathBuf);

impl Root {
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn directory(&self, name: &str) -> Result<PathBuf, String> {
        let path = self.path(name);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(path)
    }

    /// Writes `name` whole: a reader sees the old file or the new one,
    /// never part of either.
    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        let path = self.path(name);
        let temporary = self.path(&format!("{name}.new"));
        fs::write(&temporary, text)
            .and_then(|()| fs::rename(&temporary, &path))
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    fn append(&self, name: &str) -> Result<File, String> {
        let path = self.path(name);
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| format!("{}: {error}", path.display()))
    }
}

/// Single-quotes `text` for a shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `stress run`: see the module documentation.
pub fn run(options: &Options) -> Result<(), String> {
    let load = Load::from(options)?;
    let root = Root(PathBuf::from(options.required("root")?));
    let run_id: String = options.get(
        "run",
        root.0
            .file_name()
            .map_or("stress".into(), |name| name.to_string_lossy().into_owned()),
    )?;
    let sample = Duration::from_millis(options.get("sample-ms", 1_000)?);
    let start = host::monotonic_ns();
    if !root.0.is_absolute() {
        return Err("--root must be an absolute path".into());
    }
    let longest = root.path(&format!("b/profiles/{PROFILE}/api.sock"));
    if longest.as_os_str().len() > SOCKET_PATH {
        return Err(format!(
            "--root is too long for its sockets: {}",
            longest.display()
        ));
    }
    if root.path("manifest.json").exists() {
        return Err("--root already holds a run".into());
    }
    // As `stress stop` checks it, so every run that starts can be stopped.
    status::private_root(&root.0).map_err(|error| format!("not starting: {error}"))?;
    // `stress guard` creates the directory and keeps its status; nothing
    // starts without a fresh status that allows load.
    let guard = status::fresh(&root.0, start, status::FRESH)
        .map_err(|reason| format!("not starting: {reason}; run `stress guard --root` first"))?;
    if guard["state"] != "ok" {
        return Err(format!(
            "not starting: the guard reports {}",
            guard["reason"]
        ));
    }
    // A large build would compete with the load and distort what it shows.
    if guard["builds"].as_u64() != Some(0) {
        return Err(format!(
            "not starting: {} build processes are running",
            guard["builds"]
        ));
    }

    // The pane counts that fit the pseudo-terminal reserve, with headroom.
    let tabs = load.workspaces * load.tabs;
    let room = planning_room(guard["pty_room"].as_u64().unwrap_or(0));
    let counts = seed::spread(tabs, load.panes, room)
        .ok_or_else(|| format!("{room} pseudo-terminals spare: not even one pane per tab fits"))?;
    let wanted: usize = (0..tabs)
        .map(|tab| {
            if tab % 2 == 0 {
                load.panes.1
            } else {
                load.panes.0
            }
        })
        .sum();

    // Documents first, before any load, checking the guard between batches.
    let profile = Profile {
        id: PROFILE.into(),
        instance: "5e7e5500043800000000000000000001".into(),
        machine: "5e7e550004380001".into(),
        protocol: load.protocol,
    };
    eprintln!(
        "generating {} Documents of {} bytes",
        load.documents, load.document_bytes
    );
    let workload = serve::Workload {
        doc_spec: document::Spec {
            json_blocks: load.document_json_blocks,
            json_bytes: load.document_json_bytes,
            plain_images: false,
        },
        agents: load.agents,
        swarms: load.swarms,
        runs: load.runs,
        conversation_messages: load.conversation_messages,
        conversation_images: load.conversation_images,
        sheets: load.sheets,
    };
    let served = Served::with_workload(
        profile.clone(),
        load.documents,
        load.document_bytes,
        load.seed,
        workload,
        // The same gate as all other load: fresh, allowing it, no stop.
        &|| match status::allows(&root.0, 0, host::monotonic_ns()) {
            Ok(true) => Ok(()),
            Ok(false) => Err("the guard holds the load, or a stop was asked for".into()),
            Err(reason) => Err(reason),
        },
    )?;
    let revisions: Vec<Value> = served
        .revisions
        .iter()
        .map(|revision| json!({"id": revision.id, "bytes": revision.bytes, "sha256": revision.sha256}))
        .collect();

    // The private home, settings and directories, before the server, which
    // runs with them rather than this process's environment.
    let bin = root.directory("bin")?;
    let home = root.directory("home")?;
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display());
    root.write(
        "home/.profile",
        &format!("PATH={}\nexport PATH\n", quote(&path)),
    )?;
    root.directory("config/agent-interface")?;
    root.write(
        "config/agent-interface/settings.toml",
        &format!(
            "logging = \"off\"\n[setup]\nintro_seen = true\ndone = true\n\n[terms]\nversion = \"{}\"\naccepted_at = \"2026-01-01T00:00:00Z\"\n",
            agent_interface_core::TERMS_VERSION
        ),
    )?;
    for name in ["data", "state", "cache", "run", "tmp", "o", "work"] {
        root.directory(name)?;
    }

    let server = start_registered(&root.0)?;
    let _ = ROOT.set(root.0.clone());
    let (tmpdir, socket_name) = server.address();
    let uid = fs::metadata(tmpdir)
        .map_err(|error| error.to_string())?
        .uid();
    let socket = tmpdir
        .canonicalize()
        .map_err(|error| error.to_string())?
        .join(format!("tmux-{uid}"))
        .join(socket_name);
    let tmux = |args: &[&str]| server.run(args).map_err(|error| error.to_string());
    let server_pid: u32 = tmux(&["display-message", "-p", "#{pid}"])?
        .trim()
        .parse()
        .map_err(|_| "cannot read the tmux server's process ID".to_owned())?;
    // With its process ID, so a server that stops answering can be killed.
    status::register(&root.0, &socket, Some(server_pid))?;
    // Enough history for the scrollback activity's lines, on this server.
    tmux(&[
        "set-option",
        "-g",
        "history-limit",
        &load.history_limit.to_string(),
    ])?;

    // The served profile and the `backbone` command that finds it.
    let profile_dir = root.directory(&format!("b/profiles/{PROFILE}"))?;
    let served_socket = profile_dir.join("api.sock");
    serve::listen(
        Arc::new(served),
        &served_socket,
        root.append("requests.jsonl")?,
    )
    .map_err(|error| format!("cannot serve the profile: {error}"))?;
    let entry = profile.entry(&served_socket, &socket);
    serve::write_cli(&bin, &profile, &entry).map_err(|error| error.to_string())?;
    let mut seeded = seed::plan(
        load.workspaces,
        load.tabs,
        &counts,
        &load.kinds,
        PROFILE,
        &socket,
    );
    seeded.layout.show_agents = load.show_agents;
    seed::write(&root.path("library"), &seeded.layout)?;

    // A named session for every terminal pane, while the reserve allows.
    let bench = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut started = Vec::new();
    let mut stopped_at = None;
    // Sessions made since the status's reading, which its room does not
    // count yet.
    // When each session was in place: a reading that began before then may
    // not count its terminal yet.
    let mut allocated: Vec<u64> = Vec::new();
    for (number, pane) in seeded.panes.iter().enumerate() {
        let reading = status::fresh(&root.0, host::monotonic_ns(), status::STALE)
            .ok()
            .and_then(|guard| guard["monotonic_ns"].as_u64())
            .unwrap_or(0);
        let unseen = allocated.iter().filter(|&&made| made >= reading).count() as u64;
        match status::allows(&root.0, 1 + unseen, host::monotonic_ns()) {
            Ok(true) => {}
            Ok(false) => {
                stopped_at = Some(format!("the guard's limits, after {number} sessions"));
                break;
            }
            // Returning stops the server.
            Err(reason) => return Err(format!("stopping: {reason}")),
        }
        let command = match &pane.kind {
            Kind::Shell => "exec /bin/sh".to_owned(),
            Kind::Generator(activity) => format!(
                "exec {} agent-output --activity {activity} --rate {} --seed {}",
                quote(&bench.to_string_lossy()),
                load.rate,
                load.seed + number as u64
            ),
        };
        tmux(&[
            "new-session",
            "-d",
            "-s",
            &pane.session,
            "-x",
            "120",
            "-y",
            "40",
            "-e",
            &format!("HOME={}", home.display()),
            "-c",
            &root.path("work").to_string_lossy(),
            &command,
        ])?;
        started.push(pane);
        allocated.push(host::monotonic_ns());
    }

    let environment = json!({
        "HOME": home,
        "CFFIXED_USER_HOME": home,
        "TMPDIR": root.path("tmp"),
        "TMUX_TMPDIR": tmpdir.canonicalize().map_err(|error| error.to_string())?,
        "XDG_CONFIG_HOME": root.path("config"),
        "XDG_DATA_HOME": root.path("data"),
        "XDG_STATE_HOME": root.path("state"),
        "XDG_CACHE_HOME": root.path("cache"),
        "XDG_RUNTIME_DIR": root.path("run"),
        "BACKBONE_DIR": root.path("b"),
        "BACKBONE_SOCKET": root.path("b/absent.sock"),
        "PATH": path,
        "SHELL": "/bin/sh",
        "LANG": "en_US.UTF-8",
    });
    let manifest = json!({
        "run": run_id,
        "root": root.0,
        "started_monotonic_s": start as f64 / 1e9,
        "guard_at_start": guard,
        "plan": {
            "workspaces": load.workspaces,
            "tabs": load.tabs,
            "panes_wanted": wanted,
            "panes_planned": seeded.panes.len(),
            "panes_started": started.len(),
            // A run whose seeding stopped early is held and sampled, but
            // `stress launch` starts no app against it.
            "complete": stopped_at.is_none(),
            "stopped_at": stopped_at,
            "rate": load.rate,
            "seed": load.seed,
            "protocol": load.protocol,
            "history_limit": load.history_limit,
            "show_agents": load.show_agents,
            "agents": load.agents,
            "swarms": load.swarms,
            "runs": load.runs,
            "document_json_blocks": load.document_json_blocks,
            "document_json_bytes": load.document_json_bytes,
            "conversation_messages": load.conversation_messages,
            "conversation_images": load.conversation_images,
            "sheets": load.sheets.count,
            "sheet_case": load.sheets.case.map(sheets::Case::name),
        },
        "tmux": {
            "tmpdir": tmpdir,
            "socket_name": socket_name,
            "socket": socket,
            "pid": server_pid,
        },
        "library": root.path("library"),
        "profile": {"id": PROFILE, "socket": served_socket, "cli": bin.join("backbone")},
        "observe": root.path("o"),
        "app_environment": environment,
        "panes": seeded.panes.iter().map(|pane| pane_json(pane, started.iter().any(|s| s.leaf == pane.leaf))).collect::<Vec<_>>(),
        "reports": seeded.reports.iter().map(|reports| json!({
            "workspace": reports.workspace, "tab": reports.tab, "leaf": reports.leaf,
        })).collect::<Vec<_>>(),
        "documents": revisions,
    });
    root.write("manifest.json", &format!("{manifest:#}\n"))?;
    eprintln!("ready: {}", root.path("manifest.json").display());

    let held = hold(&root, &run_id, &server, server_pid, &load, &started, sample);
    // However the hold ended, the run's tmux directory, which holds the
    // app's shell sockets, goes with its server: tear down first, so the
    // app is stopped and its shells swept before then.
    let reason = match &held {
        Ok(()) => {
            let stop = fs::read_to_string(root.path("stop.json")).unwrap_or_default();
            let stop: Value = serde_json::from_str(&stop).unwrap_or_default();
            format!(
                "the run stopped: {}",
                stop["reason"].as_str().unwrap_or("unknown")
            )
        }
        Err(error) => format!("the run failed: {error}"),
    };
    status::tear_down(&root.0, &reason);
    held
}

/// The tmux program on this process's `PATH`, which the server's own
/// cleared environment does not carry.
fn tmux_program() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join("tmux"))
        .find(|candidate| candidate.is_file())
}

/// Starts the run's private tmux server only once the guard lists its
/// socket, so the guard can stop every server the run ever has.
fn start_registered(root: &Path) -> Result<TmuxServer, String> {
    // Unswept: the run stops no fixture server it did not start itself.
    TmuxServer::start_on_socket_unswept(|socket| {
        let fail = |error: String| std::io::Error::other(error);
        // The private directory test-support made for it, recorded as the
        // run's own before the server it holds exists.
        let made = socket
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| fail("a socket outside a private directory".into()))?;
        status::own(root, made).map_err(fail)?;
        status::register(root, socket, None).map_err(fail)?;
        let deadline = Instant::now() + status::STALE;
        loop {
            if root.join(status::STOP).exists() || root.join("stop.json").exists() {
                return Err(fail("a stop was asked for".into()));
            }
            let guard = status::fresh(root, host::monotonic_ns(), status::FRESH).map_err(fail)?;
            // Listed by a guard that also allows load.
            if guard["state"] != "ok" {
                return Err(fail(format!("the guard reports {}", guard["reason"])));
            }
            let acknowledged = guard["servers"].as_array().is_some_and(|servers| {
                servers
                    .iter()
                    .any(|server| server.as_str() == socket.to_str())
            });
            if acknowledged {
                break;
            }
            if Instant::now() > deadline {
                return Err(fail("the guard did not list the server's socket".into()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // The private directory holding the socket's directory.
        let tmpdir = socket
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| fail("a socket outside a private directory".into()))?;
        // The server, and every pane it starts, sees only the fixture's
        // home and directories, never this process's environment.
        let private = |name: &str| -> std::io::Result<PathBuf> {
            let path = root.join(name);
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&path)?;
            Ok(path)
        };
        let status = std::process::Command::new(
            tmux_program().ok_or_else(|| fail("tmux is not on PATH".into()))?,
        )
        .env_clear()
        .env("HOME", private("home")?)
        .env("TMPDIR", private("tmp")?)
        .env("XDG_CONFIG_HOME", private("config")?)
        .env("XDG_DATA_HOME", private("data")?)
        .env("XDG_STATE_HOME", private("state")?)
        .env("XDG_CACHE_HOME", private("cache")?)
        .env("XDG_RUNTIME_DIR", private("run")?)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("SHELL", "/bin/sh")
        .env("LANG", "en_US.UTF-8")
        .env("TMUX_TMPDIR", tmpdir)
        .current_dir(private("work")?)
        .arg("-S")
        .arg(socket)
        .args([
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            TmuxServer::SESSION,
            "-x",
            "200",
            "-y",
            "50",
            "sh",
        ])
        .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(fail(format!("tmux failed to start: {status}")))
        }
    })
    .map_err(|error| format!("cannot start tmux: {error}"))
}

fn pane_json(pane: &Pane, started: bool) -> Value {
    json!({
        "workspace": pane.workspace,
        "tab": pane.tab,
        "index": pane.index,
        "leaf": pane.leaf,
        "session": pane.session,
        "kind": pane.kind.name(),
        "started": started,
    })
}

/// Samples the load until a `stop` file appears in the root, the guard's
/// status is stale or reports a violation, or the process is interrupted.
fn hold(
    root: &Root,
    run_id: &str,
    server: &TmuxServer,
    server_pid: u32,
    load: &Load,
    started: &[&Pane],
    sample: Duration,
) -> Result<(), String> {
    let mut resources = root.append("resources.jsonl")?;
    let mut events = root.append("guard.jsonl")?;
    // Shell panes that may become OpenCode sessions, one per workspace first.
    let mut candidates: Vec<&Pane> = started
        .iter()
        .copied()
        .filter(|pane| pane.kind == Kind::Shell)
        .collect();
    candidates.sort_by_key(|pane| (pane.tab, pane.index, pane.workspace));
    let mut opencode: Vec<&Pane> = Vec::new();
    let mut last_opencode = Instant::now()
        .checked_sub(load.opencode_every)
        .unwrap_or_else(Instant::now);
    let mut last_state = None;
    let mut last_status = Value::Null;
    let reason = loop {
        let tick = Instant::now();
        let condition = fs::read_to_string(root.path("condition"))
            .map(|text| text.trim().to_owned())
            .unwrap_or_else(|_| "run".into());
        // The host as the guard last read it.
        let guard = match status::fresh(&root.0, host::monotonic_ns(), status::STALE) {
            Ok(guard) => guard,
            Err(reason) => break format!("stopping: {reason}"),
        };
        let _ = writeln!(
            resources,
            "{}",
            json!({
                "run": run_id, "kind": "host", "condition": condition,
                "monotonic_s": guard["monotonic_ns"].as_u64().unwrap_or(0) as f64 / 1e9,
                "pty_limit": guard["pty_limit"], "ptys_used": guard["ptys_used"],
                "available_memory_bytes": guard["available_memory_bytes"],
                "free_memory_bytes": guard["free_memory_bytes"],
                "swap_used_bytes": guard["swap_used_bytes"],
            })
        );
        // A server that does not answer in time ends the run, which then
        // tears it down, rather than holding the run in the query.
        let clients = match ask(server, &["list-clients", "-F", "#{client_control_mode}"]) {
            Err(Silent) => {
                break format!("the tmux server did not answer within {} s", ASK.as_secs());
            }
            Ok(text) => text.map(|text| text.lines().count()),
        };
        let mut processes = vec![("tmux", server_pid, clients)];
        if let Some(pid) = app_pid(root) {
            processes.push(("app", pid, None));
        }
        for pid in opencode_pids(server, &opencode) {
            processes.push(("opencode", pid, None));
        }
        for (role, pid, clients) in processes {
            if let Some(process) = host::process(pid) {
                let _ = writeln!(
                    resources,
                    "{}",
                    json!({
                        "run": run_id, "kind": "process", "condition": condition, "role": role,
                        "pid": pid, "monotonic_s": process.monotonic_ns as f64 / 1e9,
                        "cpu_s": process.cpu_s, "rss_bytes": process.rss_bytes,
                        "footprint_bytes": process.footprint_bytes, "threads": process.threads,
                        "fds": process.fds, "clients": clients,
                    })
                );
            }
        }
        let state = guard["state"].as_str().unwrap_or_default().to_owned();
        if last_state.as_deref() != Some(state.as_str()) {
            let _ = writeln!(
                events,
                "{}",
                json!({"run": run_id, "monotonic_s": guard["monotonic_ns"].as_u64().unwrap_or(0) as f64 / 1e9, "state": state, "reason": guard["reason"], "opencode": opencode.len()})
            );
            last_state = Some(state.clone());
        }
        last_status = guard.clone();
        match state.as_str() {
            // An OpenCode session replaces a shell, in the same terminal.
            "ok" => {
                // Checked again just before, on a status under a second old.
                if let Some(opencode_path) = &load.opencode
                    && opencode.len() < load.opencode_max
                    && last_opencode.elapsed() >= load.opencode_every
                    && let Some(next) = candidates.get(opencode.len())
                    && status::allows(&root.0, 0, host::monotonic_ns()) == Ok(true)
                {
                    start_opencode(server, root, opencode_path, next, opencode.len())?;
                    opencode.push(next);
                    last_opencode = Instant::now();
                }
            }
            "hold" => {}
            _ => break format!("the guard reports {}", guard["reason"]),
        }
        if root.path(status::STOP).exists() {
            break "a stop file".into();
        }
        std::thread::sleep(sample.saturating_sub(tick.elapsed()));
    };
    let stop = json!({
        "run": run_id,
        "reason": reason,
        "monotonic_s": host::monotonic_ns() as f64 / 1e9,
        "last_guard_status": last_status,
        "opencode_attempted": opencode.len(),
        "opencode_running": running(server, &opencode),
    });
    root.write("stop.json", &format!("{stop:#}\n"))?;
    eprintln!("stopping: {reason}");
    Ok(())
}

/// The process ID `stress launch` recorded for the app, if it did.
fn app_pid(root: &Root) -> Option<u32> {
    let text = fs::read_to_string(root.path("app.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
}

/// How long the run waits for its tmux server to answer a query.
const ASK: Duration = Duration::from_secs(2);

/// A query that got no answer in time.
#[derive(Debug, PartialEq, Eq)]
struct Silent;

/// Runs one tmux query on `server`, with test-support's isolation, for at
/// most [`ASK`]: its output, `None` if it failed, or [`Silent`].
fn ask(server: &TmuxServer, args: &[&str]) -> Result<Option<String>, Silent> {
    let mut command = std::process::Command::new("/bin/sh");
    command.arg("-c").arg(server.shell_command(args));
    bounded(command, ASK)
}

/// Runs `command` for at most `within`.
fn bounded(mut command: std::process::Command, within: Duration) -> Result<Option<String>, Silent> {
    let Ok(mut child) = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return Ok(None);
    };
    let deadline = Instant::now() + within;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
                }
                return Ok(status.success().then_some(text));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Silent);
            }
        }
    }
}

/// How many of `sessions` still run their program: a live pane process.
fn running(server: &TmuxServer, sessions: &[&Pane]) -> usize {
    sessions
        .iter()
        .filter(|pane| {
            ask(
                server,
                &[
                    "display-message",
                    "-p",
                    "-t",
                    &format!("={}:", pane.session),
                    "#{pane_dead} #{pane_pid}",
                ],
            )
            .ok()
            .flatten()
            .and_then(|text| {
                let (dead, pid) = text.trim().split_once(' ')?;
                let pid: u32 = pid.parse().ok()?;
                Some(dead == "0" && host::process(pid).is_some())
            })
            .unwrap_or(false)
        })
        .count()
}

fn opencode_pids(server: &TmuxServer, sessions: &[&Pane]) -> Vec<u32> {
    sessions
        .iter()
        .filter_map(|pane| {
            ask(
                server,
                &[
                    "display-message",
                    "-p",
                    "-t",
                    &format!("={}:", pane.session),
                    "#{pane_pid}",
                ],
            )
            .ok()
            .flatten()?
            .trim()
            .parse()
            .ok()
        })
        .collect()
}

/// Replaces `pane`'s shell with an OpenCode session that has no model
/// provider, no account and no network beyond the host itself.
fn start_opencode(
    server: &TmuxServer,
    root: &Root,
    opencode: &Path,
    pane: &Pane,
    number: usize,
) -> Result<(), String> {
    let home = root.directory(&format!("opencode/{number}"))?;
    let work = root.directory(&format!("opencode/{number}/work"))?;
    let home_text = home.to_string_lossy();
    let mut variables = vec![
        format!("HOME={home_text}"),
        format!("XDG_CONFIG_HOME={home_text}/.config"),
        format!("XDG_DATA_HOME={home_text}/.local/share"),
        format!("XDG_STATE_HOME={home_text}/.local/state"),
        format!("XDG_CACHE_HOME={home_text}/.cache"),
        format!("XDG_RUNTIME_DIR={home_text}/run"),
        "PATH=/usr/bin:/bin:/usr/sbin:/sbin".into(),
        "TERM=xterm-256color".into(),
        "LANG=en_US.UTF-8".into(),
        "NO_PROXY=localhost,127.0.0.1".into(),
        "no_proxy=localhost,127.0.0.1".into(),
        "OPENCODE_DISABLE_AUTOUPDATE=1".into(),
        "OPENCODE_DISABLE_MODELS_FETCH=1".into(),
        "OPENCODE_DISABLE_FREE_MODELS=1".into(),
        "OPENCODE_DISABLE_CLAUDE_CODE=1".into(),
        "OPENCODE_CONFIG_PROJECT_DISABLE=1".into(),
        r#"OPENCODE_CONFIG_CONTENT={"enabled_providers":[]}"#.into(),
    ];
    // Port 9 on the loopback interface refuses every connection.
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        variables.push(format!("{name}=http://127.0.0.1:9"));
    }
    let command = format!(
        "cd {} && exec env -i {} {} --standalone",
        quote(&work.to_string_lossy()),
        variables
            .iter()
            .map(|variable| quote(variable))
            .collect::<Vec<_>>()
            .join(" "),
        quote(&opencode.to_string_lossy())
    );
    server
        .run(&[
            "respawn-pane",
            "-k",
            "-t",
            &format!("={}:", pane.session),
            &command,
        ])
        .map(drop)
        .map_err(|error| format!("cannot start OpenCode in {}: {error}", pane.session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_refuses_a_root_reached_through_a_link() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("r");
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let link = parent.path().join("l");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let args = ["--root".to_owned(), link.to_string_lossy().into_owned()];
        let refused = run(&Options::parse(&args).unwrap()).unwrap_err();
        assert!(refused.contains("not a private directory"), "{refused}");
    }

    #[test]
    fn the_load_options_parse_and_refuse_bad_values() {
        let options = |args: &[&str]| {
            Options::parse(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>()).unwrap()
        };
        let load = Load::from(&options(&[])).unwrap();
        assert_eq!((load.workspaces, load.tabs, load.panes), (5, 20, (4, 5)));
        assert_eq!(load.documents, 100);
        assert!(load.kinds.contains(&Kind::Shell));
        let single = Load::from(&options(&["--panes", "3", "--mix", "top,shell"])).unwrap();
        assert_eq!(single.panes, (3, 3));
        assert_eq!(
            single.kinds,
            vec![Kind::Generator("top".into()), Kind::Shell]
        );
        assert!(Load::from(&options(&["--panes", "5-4"])).is_err());
        assert!(Load::from(&options(&["--mix", "vim"])).is_err());
        assert!(Load::from(&options(&["--tabs", "0"])).is_err());
        assert_eq!(load.protocol, 2);
        assert_eq!(
            Load::from(&options(&["--protocol", "1"])).unwrap().protocol,
            1
        );
        assert!(Load::from(&options(&["--protocol", "3"])).is_err());
        assert!(Load::from(&options(&["--rate", "fast; rm"])).is_err());
        assert!(Load::from(&options(&["--opencode", "/no/such/opencode"])).is_err());
        assert_eq!(load.history_limit, 100_000);
        assert!(!load.show_agents);
        let extended = Load::from(&options(&[
            "--history-limit",
            "10000",
            "--show-agents",
            "--agents",
            "240",
            "--swarms",
            "24",
            "--runs",
            "120",
            "--document-json-blocks",
            "4",
            "--document-json-bytes",
            "524288",
            "--conversation-messages",
            "200",
            "--conversation-images",
            "50",
        ]))
        .unwrap();
        assert_eq!(extended.history_limit, 10_000);
        assert!(extended.show_agents);
        assert_eq!(
            (
                extended.agents,
                extended.swarms,
                extended.runs,
                extended.document_json_blocks,
                extended.document_json_bytes,
                extended.conversation_messages,
                extended.conversation_images,
            ),
            (240, 24, 120, 4, 524_288, 200, 50)
        );
    }

    #[test]
    fn the_server_starts_only_once_the_guard_lists_it() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("root");
        // Without a guard, no server starts.
        assert!(start_registered(&root).is_err());
        let guarding = root.clone();
        let guard = std::thread::spawn(move || {
            let options = Options::parse(&[
                "--root".to_owned(),
                guarding.to_string_lossy().into_owned(),
                "--every-ms".into(),
                "50".into(),
                "--memory-floor-mib".into(),
                "0".into(),
                "--swap-growth-mib".into(),
                "1000000".into(),
                "--disk-floor-gib".into(),
                "0".into(),
                "--memory-pressure-max".into(),
                "4".into(),
            ])
            .unwrap();
            status::guard(&options)
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join(status::FILE).exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let server = start_registered(&root).unwrap();
        assert_eq!(
            server
                .run(&["list-sessions", "-F", "#{session_name}"])
                .unwrap()
                .trim(),
            TmuxServer::SESSION
        );
        let (tmpdir, name) = server.address();
        let uid = fs::metadata(tmpdir).unwrap().uid();
        let socket = tmpdir
            .canonicalize()
            .unwrap()
            .join(format!("tmux-{uid}"))
            .join(name);
        let listed = status::fresh(&root, host::monotonic_ns(), status::STALE).unwrap();
        assert!(
            listed["servers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|server| server.as_str() == socket.to_str())
        );
        fs::write(root.join(status::STOP), "").unwrap();
        guard.join().unwrap().unwrap();
        drop(server);
    }

    #[test]
    fn files_are_replaced_whole() {
        let directory = tempfile::tempdir().unwrap();
        let root = Root(directory.path().to_owned());
        root.write("manifest.json", "{\"a\":1}").unwrap();
        root.write("manifest.json", "{\"a\":2}").unwrap();
        assert_eq!(
            fs::read_to_string(root.path("manifest.json")).unwrap(),
            "{\"a\":2}"
        );
        assert!(!root.path("manifest.json.new").exists());
    }

    /// Run alone, in a process of its own, by the test below: starts a
    /// server the way a run does, in a process that has swept nothing yet.
    #[test]
    #[ignore = "run by a_fixture_start_leaves_other_fixture_servers_alone"]
    fn start_a_server_unswept() {
        let server = TmuxServer::start_on_socket_unswept(|socket| {
            let tmpdir = socket.parent().and_then(Path::parent).unwrap();
            let status = std::process::Command::new(tmux_program().unwrap())
                .env_remove("TMUX")
                .env("TMUX_TMPDIR", tmpdir)
                .arg("-S")
                .arg(socket)
                .args([
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    TmuxServer::SESSION,
                    "sh",
                ])
                .status()?;
            assert!(status.success());
            Ok(())
        })
        .unwrap();
        drop(server);
    }

    #[test]
    fn a_fixture_start_leaves_other_fixture_servers_alone() {
        // A fixture directory that the sweep would take for stale: its
        // creator has gone and its socket is closed.
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        let pid = gone.id();
        gone.wait().unwrap();
        let foreign = tempfile::Builder::new()
            .prefix("ai-tmux-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let sockets = foreign.path().join(format!("tmux-{}", host::uid()));
        fs::DirBuilder::new().mode(0o700).create(&sockets).unwrap();
        drop(std::os::unix::net::UnixListener::bind(sockets.join(format!("ai-{pid}-0"))).unwrap());
        // A fresh process, so its first start is the one that would sweep.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "stress::run::tests::start_a_server_unswept",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(
            sockets.join(format!("ai-{pid}-0")).exists(),
            "the foreign fixture was swept"
        );
    }

    #[test]
    fn a_capped_plan_leaves_the_guard_room_above_the_reserve() {
        for pty_room in [21, 100, 590] {
            let planned: usize = seed::spread(10, (4, 5), planning_room(pty_room))
                .unwrap()
                .iter()
                .sum();
            // The server's first session and every pane, out of the room.
            let left = pty_room - 1 - planned as u64;
            assert!(left >= PTY_HEADROOM, "{pty_room}: {left}");
        }
    }

    #[test]
    fn a_query_that_hangs_is_given_up_on() {
        let mut hang = std::process::Command::new("sleep");
        hang.arg("10");
        let started = Instant::now();
        assert_eq!(bounded(hang, Duration::from_millis(200)), Err(Silent));
        assert!(started.elapsed() < Duration::from_secs(2));
        let mut echo = std::process::Command::new("echo");
        echo.arg("hi");
        assert_eq!(bounded(echo, ASK), Ok(Some("hi\n".into())));
        let server = TmuxServer::start().unwrap();
        assert!(ask(&server, &["list-sessions"]).unwrap().is_some());
    }

    #[test]
    fn quoting_survives_single_quotes() {
        assert_eq!(quote("it's"), r"'it'\''s'");
    }
}
