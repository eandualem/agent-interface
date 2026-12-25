use super::*;
use agent_interface_test_support::TmuxServer;
use std::os::unix::fs::PermissionsExt;

fn wait_file(path: &Path) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(value) = serde_json::from_slice(&bytes)
        {
            return value;
        }
        assert!(Instant::now() < deadline, "fixture receipt did not arrive");
        thread::sleep(Duration::from_millis(10));
    }
}

fn pid(server: &TmuxServer, id: &str) -> String {
    server
        .run(&[
            "display-message",
            "-p",
            "-t",
            &format!("=terminal-{id}:"),
            "#{pane_pid}",
        ])
        .unwrap()
        .trim()
        .to_owned()
}

/// A sh function, `json`, that prints its argument as a JSON string. Fixture
/// values hold no line breaks or control characters.
const JSON_STRING: &str =
    r#"json() { printf '"%s"' "$(printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g')"; }"#;

/// `path` as one single-quoted sh word.
fn sh_quoted(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', r"'\''"))
}

#[test]
fn ordinary_shell_creation_is_isolated_and_reuses_sessions() {
    let server = TmuxServer::start().unwrap();
    // Only this disposable server is changed. Use a non-login POSIX command
    // interpreter so the synthetic shell never involves user shell startup files.
    server
        .run(&["set-option", "-g", "default-shell", "/bin/sh"])
        .unwrap();
    let socket = server.socket().unwrap();
    let socket = socket.as_path();
    let root = server.address().0;
    let cwd = root.join("ordinary #{session_name} ## path;");
    let home = root.join("home");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::create_dir(&home).unwrap();
    // A tmux client HOME does not replace an existing server HOME. Keep real
    // fallback shells away from the runner's profile and ENV startup files.
    server
        .run(&["set-environment", "-g", "HOME", home.to_str().unwrap()])
        .unwrap();
    for name in ["ENV", "BASH_ENV", "ZDOTDIR"] {
        server.run(&["set-environment", "-gu", name]).unwrap();
    }
    let shell = root.join("fixture ' shell;");
    std::fs::write(
        &shell,
        format!(
            r#"#!/bin/sh
{JSON_STRING}
args= separator=
for arg do args="$args$separator$(json "$arg")"; separator=,; done
environment= separator=
for name in TMUX TMUX_PANE TMUX_TMPDIR SSH_AUTH_SOCK AGENT_INTERFACE_CORE_DIR AGENT_INTERFACE_CORE_AGENT \
    XDG_CONFIG_HOME XDG_CONFIG_DIRS XDG_DATA_HOME XDG_DATA_DIRS XDG_CACHE_HOME XDG_STATE_HOME \
    XDG_RUNTIME_DIR FIXTURE_SECRET; do
    if eval "[ \"\${{$name+set}}\" ]"; then eval "value=\$$name"; value=$(json "$value"); else value=null; fi
    environment="$environment$separator\"$name\":$value"; separator=,
done
proof="${{0%/*}}/proof-$$.json"
printf '{{"cwd":%s,"args":[%s],"environment":{{%s}}}}' "$(json "$(pwd -P)")" "$args" "$environment" > "$proof.part"
mv "$proof.part" "$proof"
while :; do sleep 60; done
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut environment = Environment::capture().unwrap();
    environment.shell = shell.clone();
    environment.home = home.canonicalize().unwrap();
    environment.cwd = cwd.canonicalize().unwrap();
    for name in CONTEXT {
        environment.variables.remove(OsStr::new(name));
    }
    environment
        .variables
        .insert("SSH_AUTH_SOCK".into(), "fixture socket ' ; value".into());
    environment
        .variables
        .insert("AGENT_INTERFACE_CORE_DIR".into(), "/tmp/custom-core".into());
    environment
        .variables
        .insert("AGENT_INTERFACE_CORE_AGENT".into(), "must-not-pass".into());
    environment
        .variables
        .insert("XDG_CONFIG_HOME".into(), "".into());
    environment
        .variables
        .insert("FIXTURE_SECRET".into(), "must-not-pass".into());
    server
        .run(&[
            "set-environment",
            "-g",
            "SSH_AUTH_SOCK",
            "stale-server-socket",
        ])
        .unwrap();
    server
        .run(&[
            "set-environment",
            "-g",
            "XDG_DATA_HOME",
            "stale-server-data",
        ])
        .unwrap();
    // The server holds what the test runner had, which an agent's session
    // gives its own marker; only what the snapshot carries is under test.
    for name in ["FIXTURE_SECRET", "AGENT_INTERFACE_CORE_AGENT"] {
        server.run(&["set-environment", "-gu", name]).unwrap();
    }
    let request = Request {
        id: "000000000001".into(),
        cwd: Some(cwd.clone()),
    };
    ensure(socket, &[request], &environment).unwrap();
    let first_pid = pid(&server, "000000000001");
    let proof = wait_file(&root.join(format!("proof-{first_pid}.json")));
    assert_eq!(proof["cwd"], cwd.canonicalize().unwrap().to_str().unwrap());
    assert_eq!(proof["args"], serde_json::json!(["-l", "-i"]));
    assert!(proof["environment"]["TMUX"].is_null());
    assert!(proof["environment"]["TMUX_PANE"].is_null());
    assert!(proof["environment"]["TMUX_TMPDIR"].is_null());
    assert_eq!(
        proof["environment"]["SSH_AUTH_SOCK"],
        "fixture socket ' ; value"
    );
    assert_eq!(
        proof["environment"]["AGENT_INTERFACE_CORE_DIR"],
        "/tmp/custom-core"
    );
    assert!(proof["environment"]["AGENT_INTERFACE_CORE_AGENT"].is_null());
    assert_eq!(proof["environment"]["XDG_CONFIG_HOME"], "");
    assert!(proof["environment"]["XDG_DATA_HOME"].is_null());
    assert!(proof["environment"]["FIXTURE_SECRET"].is_null());
    for (command, option, expected) in [
        ("show-options", "status", "off"),
        ("show-options", "mouse", "on"),
        ("show-window-options", "remain-on-exit", "on"),
    ] {
        assert_eq!(
            server
                .run(&[command, "-v", "-t", "=terminal-000000000001:", option])
                .unwrap()
                .trim(),
            expected
        );
    }
    environment.variables.remove(OsStr::new("SSH_AUTH_SOCK"));
    environment
        .variables
        .insert("XDG_CONFIG_HOME".into(), "new-context".into());
    ensure(
        socket,
        &[
            Request {
                id: "000000000001".into(),
                cwd: Some(home.clone()),
            },
            Request {
                id: "000000000002".into(),
                cwd: Some(root.join("missing")),
            },
        ],
        &environment,
    )
    .unwrap();
    assert_eq!(pid(&server, "000000000001"), first_pid);
    let second_pid = pid(&server, "000000000002");
    assert_ne!(second_pid, first_pid);
    let second = wait_file(&root.join(format!("proof-{second_pid}.json")));
    assert_eq!(
        second["cwd"],
        home.canonicalize().unwrap().to_str().unwrap()
    );
    assert!(second["environment"]["SSH_AUTH_SOCK"].is_null());
    assert_eq!(second["environment"]["XDG_CONFIG_HOME"], "new-context");
    assert_eq!(
        wait_file(&root.join(format!("proof-{first_pid}.json"))),
        proof
    );
    // Force a real new-session command error after a successful list-sessions,
    // then retry through the unchanged shared lock file.
    let lock_path = format!("{}.viewer-lock", socket.display());
    let before = std::fs::metadata(&lock_path).unwrap();
    let original_path = environment.variables[OsStr::new("PATH")].clone();
    let tmux = std::env::split_paths(&original_path)
        .map(|path| path.join("tmux"))
        .find(|path| path.is_file())
        .unwrap();
    let tools = root.join("failure-tools");
    std::fs::create_dir(&tools).unwrap();
    let calls = root.join("failed-creation-calls.txt");
    let wrapper = tools.join("tmux");
    // Each call is recorded as one line: its exit status, then its arguments.
    let script = format!(
        r#"#!/bin/sh
count=$#
for arg do
    set -- "$@" "$arg"
    [ "$arg" != new-session ] || set -- "$@" -Z
done
shift "$count"
{tmux} "$@"
status=$?
printf '%s %s\n' "$status" "$*" >> {calls}
exit "$status"
"#,
        tmux = sh_quoted(&tmux),
        calls = sh_quoted(&calls),
    );
    std::fs::write(&wrapper, script).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut path = tools.as_os_str().to_owned();
    path.push(":");
    path.push(&original_path);
    environment.variables.insert("PATH".into(), path);
    let retry = [Request {
        id: "000000000003".into(),
        cwd: None,
    }];
    // A process another test thread is starting can still hold the wrapper's
    // write handle; Linux refuses to run it (ETXTBSY) until that process has
    // started. The refusal comes before the wrapper runs, so retrying is clean.
    let deadline = Instant::now() + Duration::from_secs(5);
    let error = loop {
        let error = ensure(socket, &retry, &environment).unwrap_err();
        if error.raw_os_error() != Some(libc::ETXTBSY) || Instant::now() >= deadline {
            break error;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        error.to_string().contains("Ordinary-shell command failed"),
        "{error}"
    );
    let calls = std::fs::read_to_string(&calls).unwrap();
    let calls: Vec<(&str, Vec<&str>)> = calls
        .lines()
        .map(|line| {
            let (status, args) = line.split_once(' ').unwrap();
            (status, args.split(' ').collect())
        })
        .collect();
    // The usual tmux is on PATH too, so this one is asked for its version first.
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0], ("0", vec!["-V"]));
    assert!(calls[1].1.contains(&"list-sessions"));
    assert_eq!(calls[1].0, "0");
    assert!(calls[2].1.contains(&"new-session"));
    assert_ne!(calls[2].0, "0");
    let lock = OpenOptions::new().append(true).open(&lock_path).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(lock.metadata().unwrap().ino(), before.ino());
    drop(lock);
    environment.variables.insert("PATH".into(), original_path);
    ensure(socket, &retry, &environment).unwrap();
    assert!(!pid(&server, "000000000003").is_empty());
    let after = std::fs::metadata(&lock_path).unwrap();
    assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
    assert!(server.run(&["list-clients"]).unwrap().is_empty());
}

#[test]
fn fifo_lock_is_rejected_without_waiting_for_a_reader() {
    let server = TmuxServer::start().unwrap();
    let socket = server.socket().unwrap();
    let socket = socket.as_path();
    let lock = format!("{}.viewer-lock", socket.display());
    assert!(
        Command::new("mkfifo")
            .arg(&lock)
            .status()
            .unwrap()
            .success()
    );
    let start = Instant::now();
    assert!(
        ensure(
            socket,
            &[Request {
                id: "000000000001".into(),
                cwd: None
            }],
            &Environment::capture().unwrap()
        )
        .is_err()
    );
    assert!(start.elapsed() < Duration::from_secs(1));
}

/// Other windows give up on the shell lock after ten seconds, and the first
/// start of a tmux can take longer than that.
#[test]
fn no_window_waits_for_the_lock_while_a_tmux_is_asked_for_its_version() {
    let server = TmuxServer::start().unwrap();
    let socket = server.socket().unwrap();
    let root = tempfile::tempdir().unwrap();
    let (asked, go) = (root.path().join("asked"), root.path().join("go"));
    let slow = root.path().join("tmux");
    std::fs::write(
        &slow,
        format!(
            "#!/bin/sh\n: >{}\nwhile [ ! -e {} ]; do sleep 0.01; done\necho 'tmux 3.3'\n",
            sh_quoted(&asked),
            sh_quoted(&go)
        ),
    )
    .unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The slow one comes first and is too old, so the usual one is used.
    let mut path = root.path().as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    let variables = std::env::vars_os()
        .filter(|(name, _)| name != "PATH")
        .chain([("PATH".into(), path)]);
    let environment = Environment::from_variables(variables, root.path().to_owned()).unwrap();
    let request = Request {
        id: "0123456789ab".into(),
        cwd: None,
    };
    let creator = {
        let socket = socket.clone();
        thread::spawn(move || ensure(&socket, &[request], &environment))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !asked.exists() {
        assert!(Instant::now() < deadline, "the slow tmux was not asked");
        thread::sleep(Duration::from_millis(5));
    }
    let mut lock = socket.as_os_str().to_owned();
    lock.push(".viewer-lock");
    let held = File::open(&lock).is_ok_and(|lock| lock.try_lock().is_err());
    std::fs::write(&go, "").unwrap();
    creator.join().unwrap().unwrap();
    assert!(!held, "the lock was held while a tmux was asked");
    assert!(!pid(&server, "0123456789ab").is_empty());
}

#[test]
fn an_exited_ordinary_shell_is_kept_rather_than_restarted() {
    let server = TmuxServer::start().unwrap();
    let socket = server.socket().unwrap();
    let root = server.address().0;
    // It runs until the test creates its sentinel file, then exits.
    let shell = root.join("exiting-shell");
    let sentinel = root.join("exiting-shell.exit");
    std::fs::write(
        &shell,
        "#!/bin/sh\nwhile [ ! -e \"$0.exit\" ]; do sleep 0.05; done\n",
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut environment = Environment::capture().unwrap();
    environment.shell = shell;
    environment.home = root.to_owned();
    environment.cwd = root.to_owned();
    for name in CONTEXT {
        environment.variables.remove(OsStr::new(name));
    }
    let request = || {
        [Request {
            id: "000000000001".into(),
            cwd: None,
        }]
    };
    ensure(&socket, &request(), &environment).unwrap();
    // ensure has set remain-on-exit, so the pane stays once the shell exits.
    std::fs::write(&sentinel, "").unwrap();
    let dead = || {
        server
            .run(&[
                "display-message",
                "-p",
                "-t",
                "=terminal-000000000001:",
                "#{pane_dead}",
            ])
            .unwrap()
            .trim()
            .to_owned()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while dead() != "1" {
        assert!(Instant::now() < deadline, "the shell did not exit");
        thread::sleep(Duration::from_millis(20));
    }
    let exited = pid(&server, "000000000001");
    ensure(&socket, &request(), &environment).unwrap();
    assert_eq!(dead(), "1");
    assert_eq!(pid(&server, "000000000001"), exited);
    let sessions = server
        .run(&["list-sessions", "-F", "#{session_name}"])
        .unwrap();
    assert_eq!(
        sessions
            .lines()
            .filter(|name| *name == "terminal-000000000001")
            .count(),
        1
    );
}

#[test]
fn shell_guards_skip_desktop_symlink_and_find_later_core_cli() {
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Cleanup(std::env::temp_dir().join(format!(
        "agent-interface-guard-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    std::fs::create_dir_all(&root.0).unwrap();
    let guard_root = install_guard(&root.0).unwrap();
    let home = root.0.join("home");
    let desktop_dir = root.0.join("app");
    let first_dir = root.0.join("first");
    let second_dir = root.0.join("second");
    for dir in [&home, &desktop_dir, &first_dir, &second_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let desktop_bin = desktop_dir.join("agent-interface-desktop");
    std::fs::write(&desktop_bin, "#!/bin/sh\nexit 99\n").unwrap();
    std::fs::set_permissions(&desktop_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Preserved user-created desktop symlink ahead of a valid Core CLI on PATH.
    let desktop_link = first_dir.join("agent-interface");
    std::os::unix::fs::symlink(&desktop_bin, &desktop_link).unwrap();
    let core_cli = second_dir.join("agent-interface");
    std::fs::write(&core_cli, "#!/bin/sh\necho 'agent-interface 0.5.0'\n").unwrap();
    std::fs::set_permissions(&core_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let find_shell = |name: &str| -> Option<PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join(name))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
            })
    };

    let both_paths = format!(
        "{}:{}:/usr/bin:/bin",
        first_dir.display(),
        second_dir.display()
    );
    let desktop_only_path = format!("{}:/usr/bin:/bin", first_dir.display());
    // PATH with no `readlink` so symlink resolution fails closed.
    let no_readlink_path = first_dir.display().to_string();
    let guard_sh = guard_root.join("guard.sh");
    let guard_fish = guard_root.join("fish/guard.fish");

    let run_posix = |shell: &Path, path: &str| {
        Command::new(shell)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", path)
            .args([
                "-c",
                &format!(". '{}' && __agent_interface_find_core", guard_sh.display()),
            ])
            .output()
            .unwrap()
    };

    // Bash is required; zsh is tested when installed on the host.
    let mut posix_shells = vec![find_shell("bash").expect("bash on PATH")];
    if let Some(zsh) = find_shell("zsh") {
        posix_shells.push(zsh);
    }
    for shell in posix_shells {
        let found = run_posix(&shell, &both_paths);
        assert!(
            found.status.success(),
            "{} failed: {}",
            shell.display(),
            String::from_utf8_lossy(&found.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&found.stdout).trim(),
            core_cli.to_string_lossy(),
            "{} should skip desktop symlink and pick later Core CLI",
            shell.display()
        );
        for path in [&desktop_only_path, &no_readlink_path] {
            let absent = run_posix(&shell, path);
            assert!(
                !absent.status.success() && absent.stdout.is_empty(),
                "{} should return no Core CLI for PATH={path}",
                shell.display()
            );
        }
    }

    if let Some(fish) = find_shell("fish") {
        let run_fish = |path: &str| {
            Command::new(&fish)
                .env_clear()
                .env("HOME", &home)
                .env("PATH", path)
                .args([
                    "--no-config",
                    "-c",
                    &format!(
                        "source '{}'; __agent_interface_find_core",
                        guard_fish.display()
                    ),
                ])
                .output()
                .unwrap()
        };
        let found = run_fish(&both_paths);
        assert!(
            found.status.success(),
            "fish failed: {}",
            String::from_utf8_lossy(&found.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&found.stdout).trim(),
            core_cli.to_string_lossy(),
            "fish should skip desktop symlink and pick later Core CLI"
        );
        for path in [&desktop_only_path, &no_readlink_path] {
            let absent = run_fish(path);
            assert!(
                !absent.status.success() && absent.stdout.is_empty(),
                "fish should return no Core CLI for PATH={path}"
            );
        }
    }

    // Legacy v0.4.2 Linux launcher: ~/.local/bin/agent-interface -> ~/.local/lib/agent-interface/bin/agent-interface
    let legacy_home = root.0.join("legacy-home");
    let legacy_root = legacy_home.join(".local/lib/agent-interface");
    let legacy_bin = legacy_root.join("bin/agent-interface");
    let legacy_link = legacy_home.join(".local/bin/agent-interface");
    let core_dir = root.0.join("core-dir");
    let managed_core_cli = core_dir.join("bin/agent-interface");
    for path in [&legacy_bin, &managed_core_cli] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        legacy_root.join("INSTALLER"),
        "io.github.eandualem.agent-interface\n",
    )
    .unwrap();
    std::fs::create_dir_all(legacy_link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&legacy_bin, &legacy_link).unwrap();

    let legacy_path = format!("{}:/usr/bin:/bin", legacy_link.parent().unwrap().display());
    // Directory symlink pointing to the legacy desktop `bin/` directory on PATH
    // ahead of a valid Core CLI (tests physical parent directory resolution).
    let dir_symlink = root.0.join("tools");
    std::os::unix::fs::symlink(legacy_root.join("bin"), &dir_symlink).unwrap();
    let dir_symlink_path = format!(
        "{}:{}:/usr/bin:/bin",
        dir_symlink.display(),
        second_dir.display()
    );
    for shell_name in ["bash", "zsh"] {
        let Some(shell) = find_shell(shell_name) else {
            continue;
        };
        let found = Command::new(&shell)
            .env_clear()
            .env("HOME", &legacy_home)
            .env("AGENT_INTERFACE_CORE_DIR", &core_dir)
            .env("PATH", &legacy_path)
            .args([
                "-c",
                &format!(". '{}' && __agent_interface_find_core", guard_sh.display()),
            ])
            .output()
            .unwrap();
        assert!(
            found.status.success(),
            "{shell_name} failed on legacy launcher: {}",
            String::from_utf8_lossy(&found.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&found.stdout).trim(),
            managed_core_cli.to_string_lossy(),
            "{shell_name} should skip v0.4.2 Linux desktop launcher and pick Core CLI"
        );
        let via_dir_link = Command::new(&shell)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &dir_symlink_path)
            .args([
                "-c",
                &format!(
                    "cd() {{ printf 'NOISE\\n'; builtin cd \"$@\"; }}; chpwd() {{ printf 'CHPWD\\n'; }}; . '{}' && __agent_interface_find_core",
                    guard_sh.display()
                ),
            ])
            .output()
            .unwrap();
        assert!(via_dir_link.status.success());
        assert_eq!(
            String::from_utf8_lossy(&via_dir_link.stdout).trim(),
            core_cli.to_string_lossy(),
            "{shell_name} should resolve physical parent directory symlinks when filtering legacy desktop"
        );
    }
    if let Some(fish) = find_shell("fish") {
        let found = Command::new(&fish)
            .env_clear()
            .env("HOME", &legacy_home)
            .env("AGENT_INTERFACE_CORE_DIR", &core_dir)
            .env("PATH", &legacy_path)
            .args([
                "--no-config",
                "-c",
                &format!(
                    "source '{}'; __agent_interface_find_core",
                    guard_fish.display()
                ),
            ])
            .output()
            .unwrap();
        assert!(
            found.status.success(),
            "fish failed on legacy launcher: {}",
            String::from_utf8_lossy(&found.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&found.stdout).trim(),
            managed_core_cli.to_string_lossy(),
            "fish should skip v0.4.2 Linux desktop launcher and pick Core CLI"
        );
        let via_dir_link = Command::new(&fish)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &dir_symlink_path)
            .args([
                "--no-config",
                "-c",
                &format!(
                    "source '{}'; __agent_interface_find_core",
                    guard_fish.display()
                ),
            ])
            .output()
            .unwrap();
        assert!(via_dir_link.status.success());
        assert_eq!(
            String::from_utf8_lossy(&via_dir_link.stdout).trim(),
            core_cli.to_string_lossy(),
            "fish should resolve physical parent directory symlinks when filtering legacy desktop"
        );
    }
}
