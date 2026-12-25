//! What first run fixes: Git or tmux with the system's own installer and an
//! agent tool with its official script, each on the person's click; and the
//! agent service, which first run starts by itself with Agent Interface Core's own
//! setup: it keeps a profile the computer has, or sets one up with this
//! installation's login service. Every fix runs off the UI thread with a
//! deadline, and a failure explains itself.

use super::super::own_tmux::{self, Placed};
use agent_interface_roster::profiles::setup::{
    EVENT_LIMIT, LINE_LIMIT, OUTPUT_LIMIT, one_line, token, unique_keys,
};
use std::{
    io::Read,
    os::unix::fs::FileExt,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Long enough for a package manager or an installer script on a slow line.
const LIMIT: Duration = Duration::from_secs(15 * 60);
/// How much of a failed command's output is kept to explain it.
const TAIL: usize = 16 * 1024;
/// Agent Interface Core's own setup waits up to 30 s for its service; this leaves
/// room for a slow first start.
const SETUP_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How often one setup request is sent when what came of it isn't known.
const SENDS: usize = 3;

/// Apple's installer for the command line tools, which `xcode-select` opens.
#[cfg(target_os = "macos")]
const APPLES_INSTALLER: &str =
    "/System/Library/CoreServices/Install Command Line Developer Tools.app";

/// How a fix ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It finished; check the computer again.
    Done,
    /// The system's own installer opened and finishes there; keep checking.
    Opened,
    /// It could not be done, and why, in a sentence.
    Failed(String),
}

/// Find a command in the PATH setup found, or in the usual system places.
fn find(command: &str, path_env: &str) -> Option<PathBuf> {
    std::env::split_paths(path_env)
        .chain(
            [
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
            ]
            .map(PathBuf::from),
        )
        .map(|directory| directory.join(command))
        .find(|path| path.is_file())
}

/// Install Git or tmux, by the name both the command and its package share.
pub fn package(name: &'static str, path_env: &str) -> Outcome {
    if cfg!(target_os = "macos") {
        if name == "git" {
            // Apple's own installer for the command line tools, which include Git.
            // One that is open already only has to come forward.
            if apples_installer().is_some() {
                return Outcome::Opened;
            }
            return match run(Command::new("/usr/bin/xcode-select").arg("--install"), path_env) {
                Ok(()) => Outcome::Opened,
                Err(_) => Outcome::Failed(
                    "The command line tools installer could not open. Open Software Update, then try again.".into(),
                ),
            };
        }
        return tmux_on_a_mac(own_tmux::place(), find("brew", path_env), path_env);
    }
    // Linux: the distribution's package manager, behind the desktop's own
    // password prompt. Without that prompt there is no safe way to ask.
    let managers: [(&str, &[&str]); 4] = [
        ("apt-get", &["install", "-y"]),
        ("dnf", &["install", "-y"]),
        ("pacman", &["-S", "--noconfirm"]),
        ("zypper", &["--non-interactive", "install"]),
    ];
    let Some((manager, arguments)) = managers
        .iter()
        .find_map(|(manager, arguments)| find(manager, path_env).map(|path| (path, *arguments)))
    else {
        return Outcome::Failed(format!(
            "This system's package manager isn't one setup knows. Install {name} with it, then choose Check again."
        ));
    };
    let Some(prompt) = find("pkexec", path_env) else {
        return Outcome::Failed(format!(
            "Installing {name} needs an administrator password, and this desktop has no prompt for it. Install {name} from a terminal, then choose Check again."
        ));
    };
    let mut command = Command::new(prompt);
    command.arg(manager).args(arguments).arg(name);
    finished(run(&mut command, path_env))
}

/// The process of Apple's installer while it runs, and whether it is the
/// active app. Right after a click in our window both may still say they are.
#[cfg(target_os = "macos")]
fn apples_installer() -> Option<(u32, bool)> {
    use objc2_app_kit::{NSRunningApplication, NSWorkspace};
    let running = NSWorkspace::sharedWorkspace().runningApplications();
    let installer = running.to_vec().into_iter().find(|app| {
        app.bundleURL()
            .and_then(|url| url.path())
            .is_some_and(|path| path.to_string() == APPLES_INSTALLER)
    })?;
    let pid = u32::try_from(installer.processIdentifier()).ok()?;
    let ours = NSRunningApplication::currentApplication().isActive();
    Some((pid, installer.isActive() && !ours))
}

#[cfg(not(target_os = "macos"))]
fn apples_installer() -> Option<(u32, bool)> {
    None
}

/// Whether the installer that opened is the active app. If it runs and is
/// not, it is asked to come forward. Called on the main thread.
#[cfg(target_os = "macos")]
pub fn in_front() -> bool {
    match apples_installer() {
        Some((_, true)) => true,
        Some((pid, false)) => {
            crate::agent_browser::bring_forward(pid);
            false
        }
        None => false,
    }
}

/// No other system's installer opens a window of its own.
#[cfg(not(target_os = "macos"))]
pub fn in_front() -> bool {
    true
}

/// The app's own tmux, tried again, or Homebrew's where that can't be used.
fn tmux_on_a_mac(own: Placed, brew: Option<PathBuf>, path_env: &str) -> Outcome {
    match (own, brew) {
        (Placed::Usable(_), _) => Outcome::Done,
        (_, Some(brew)) => finished(run(Command::new(brew).args(["install", "tmux"]), path_env)),
        (Placed::Failed(reason), None) => Outcome::Failed(reason),
        (Placed::Nothing, None) => Outcome::Failed(
            "tmux installs with Homebrew, which isn't on this Mac yet. Install Homebrew from brew.sh, then try again.".into(),
        ),
    }
}

/// Install an agent tool with its official command. Its download is piped
/// into a shell, so `pipefail` makes a failed download fail the install.
pub fn tool(install: &str, path_env: &str) -> Outcome {
    let Some(bash) = find("bash", path_env) else {
        return Outcome::Failed("Installing it needs bash, which isn't on this computer.".into());
    };
    finished(run(
        Command::new(bash).args(["-o", "pipefail", "-c", install]),
        path_env,
    ))
}

/// Set this computer up with Agent Interface Core's own setup, `initialize`: it
/// keeps a profile the computer has, or makes the first one with the core
/// starter and this installation's login service. The app restarts no
/// service itself: it can't tell safely whose a login service is, and setup
/// starts this installation's own. `request` is this run's request: it is
/// kept while setup says the same request may follow, so Try again sends
/// it again, and a new one is made otherwise. `tmux` is what terminals use.
pub fn initialize_core(
    core: &Path,
    path_env: &str,
    request: &mut Option<String>,
    profile_name: &str,
    tmux: Option<&Path>,
) -> Result<Option<FirstProfile>, String> {
    // A request kept from an earlier click reached setup then.
    let reached = request.is_some();
    let request_id = request
        .get_or_insert_with(|| uuid::Uuid::now_v7().simple().to_string())
        .clone();
    let result = initialize(core, path_env, &request_id, profile_name, reached, tmux);
    if !result.as_ref().is_err_and(|stopped| stopped.again) {
        *request = None;
    }
    result.map_err(|stopped| stopped.said)
}

/// The profile setup made or kept, as its result names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstProfile {
    /// `data.profile.profile_id`.
    pub id: String,
    /// The computer had it already (`existing_preserved`): its own settings
    /// stay as they are.
    pub kept: bool,
}

/// Why `initialize` stopped, and whether the same request may follow it.
struct Stopped {
    said: String,
    again: bool,
}

/// The `initialize` request first run sends, under `request_id`, for the
/// profile the person named.
fn initialize_request(request_id: &str, profile_name: &str) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 4,
        "request_id": request_id,
        "action": "initialize",
        "profile_name": profile_name,
        "service": "user",
        "starter_profile": "core-v1",
    })
}

/// Run one `initialize` request until setup says what came of it. The
/// request is made once: after lost output or an outcome not known, it is
/// sent again as it was, up to [`SENDS`] times. Any other answer stops it,
/// in setup's own words.
/// The profile setup made or kept, as `data.profile` names it.
fn initialize(
    core: &Path,
    path_env: &str,
    request_id: &str,
    profile_name: &str,
    mut reached: bool,
    tmux: Option<&Path>,
) -> Result<Option<FirstProfile>, Stopped> {
    let request = initialize_request(request_id, profile_name).to_string();
    let deadline = Instant::now() + SETUP_LIMIT;
    let mut last = None;
    // Whether setup ran with this request: until it has, a failure here is
    // known to have changed nothing, and Try again makes a new request.
    for _ in 0..SENDS {
        // What came of a send that ran out of time isn't known.
        let sent =
            send(core, path_env, &request, request_id, deadline).map_err(|(said, ran)| {
                Stopped {
                    said,
                    again: reached || ran,
                }
            })?;
        reached = true;
        let Some(answer) = sent else {
            // No readable answer: the same request finds out what came of it.
            continue;
        };
        let said = answer.said();
        match (
            answer.status.as_str(),
            answer.code.as_str(),
            answer.retry.as_str(),
        ) {
            ("completed", "initialized" | "existing_preserved", _) => {
                return Ok(answer.profile.map(|id| FirstProfile {
                    id,
                    kept: answer.code == "existing_preserved",
                }));
            }
            // Sent, with what came of it not known, or stopped before it
            // changed anything: the same request again.
            (_, "outcome_unknown" | "setup_failed", "same_request") => {}
            // Anything else, service_unavailable among them, is the person's
            // to act on: Try again sends the same request when setup says so.
            _ => {
                let again = answer.retry == "same_request";
                let old =
                    own_tmux::core_misses_ours(core, path_env, &answer.code, &answer.message, tmux);
                let said = if old {
                    own_tmux::CORE_TOO_OLD.into()
                } else {
                    said
                };
                return Err(Stopped { said, again });
            }
        }
        last = Some(said);
    }
    // Lost every time: the same request finds out what came of it.
    Err(Stopped {
        said: last
            .unwrap_or_else(|| "Agent Interface Core's setup did not report a result.".into()),
        again: true,
    })
}

/// What setup answered.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: String,
    code: String,
    message: String,
    retry: String,
    /// `data.profile.profile_id`, when the answer names a profile.
    profile: Option<String>,
}

impl Answer {
    /// Whether `exit` is the code setup ends with for this answer: 0
    /// completed, 1 failed, 2 an invalid request, 3 action required. A
    /// status this app doesn't know has none to match.
    fn exits(&self, exit: Option<i32>) -> bool {
        match self.status.as_str() {
            "completed" | "failed" | "action_required" if self.code == "invalid_request" => {
                exit == Some(2)
            }
            "completed" => exit == Some(0),
            "failed" => exit == Some(1),
            "action_required" => exit == Some(3),
            _ => true,
        }
    }

    /// The answer's own words for a person, else its code.
    fn said(&self) -> String {
        let message = one_line(&self.message);
        format!(
            "Agent Interface Core's setup stopped: {}",
            if message.is_empty() {
                &self.code
            } else {
                &message
            }
        )
    }
}

/// Send `request` with `agent-interface setup --file F --jsonl` and read its
/// answer. `None` when what it printed is not one. A failure says whether
/// setup ran.
fn send(
    core: &Path,
    path_env: &str,
    request: &str,
    request_id: &str,
    deadline: Instant,
) -> Result<Option<Answer>, (String, bool)> {
    let local = |said: &str| (said.to_owned(), false);
    let mut file = tempfile::NamedTempFile::new()
        .map_err(|_| local("Setup could not create a temporary file."))?;
    std::io::Write::write_all(&mut file, request.as_bytes())
        .map_err(|_| local("Setup could not write its request."))?;
    let output =
        tempfile::tempfile().map_err(|_| local("Setup could not create a temporary file."))?;
    let mut child = Command::new(core)
        .args(["setup", "--file"])
        .arg(file.path())
        .arg("--jsonl")
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(
            output
                .try_clone()
                .map_err(|_| local("Setup could not create a temporary file."))?,
        )
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            (
                format!("Agent Interface Core's setup could not start: {error}."),
                false,
            )
        })?;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err((
                    "Agent Interface Core's setup took too long and was stopped.".into(),
                    true,
                ));
            }
        }
    };
    let mut printed = String::new();
    let read = std::io::Seek::rewind(&mut &output).and_then(|_| {
        (&output)
            .take(OUTPUT_LIMIT as u64 + 1)
            .read_to_string(&mut printed)
    });
    if read.is_err() || printed.len() > OUTPUT_LIMIT {
        return Ok(None);
    }
    // An answer its exit contradicts is no readable answer.
    Ok(answer(&printed, request_id).filter(|answer| answer.exits(exit)))
}

/// What setup answered `request_id`, from the lines it printed: each an
/// event of that request, in order, and the last its `initialize` result.
/// `None` when what it printed is not that.
fn answer(printed: &str, request_id: &str) -> Option<Answer> {
    use serde::Deserialize;
    use serde_json::Value;
    // What every line has; then only the fields its own kind defines, so a
    // field of the other kind, of any type, is ignored. Each is read from
    // the line itself, so a field it defines said twice is refused.
    #[derive(Deserialize)]
    struct Line {
        schema_version: u32,
        request_id: String,
        seq: u64,
        #[serde(rename = "type")]
        kind: String,
    }
    #[derive(Deserialize)]
    struct Step {
        step: String,
        status: String,
    }
    #[derive(Deserialize)]
    struct Done {
        action: String,
        status: String,
        code: String,
        message: String,
        retry: String,
        completed_steps: Vec<String>,
        data: Value,
    }
    let mut seq = 0;
    let mut result = None;
    for text in printed.lines() {
        // Bounded as a first agent's events are, nothing after the result,
        // and every value kept as it came a bounded token.
        if text.len() > LINE_LIMIT || result.is_some() {
            return None;
        }
        if text.trim().is_empty() {
            continue;
        }
        // No key said twice anywhere in it, its data among them.
        if !unique_keys(text.as_bytes()) {
            return None;
        }
        let line: Line = serde_json::from_str(text).ok()?;
        if line.schema_version != 4
            || line.request_id != request_id
            || line.seq <= seq
            || line.seq > EVENT_LIMIT
        {
            return None;
        }
        seq = line.seq;
        match line.kind.as_str() {
            "step" => {
                let step: Step = serde_json::from_str(text).ok()?;
                if !token(&step.step) || !token(&step.status) {
                    return None;
                }
            }
            "result" => {
                let done: Done = serde_json::from_str(text).ok()?;
                if done.action != "initialize"
                    || !done.data.is_object()
                    || ![&done.status, &done.code, &done.retry]
                        .into_iter()
                        .all(|value| token(value))
                    || !done.completed_steps.iter().all(|step| token(step))
                {
                    return None;
                }
                result = Some(Answer {
                    status: done.status,
                    code: done.code,
                    message: done.message,
                    retry: done.retry,
                    profile: done
                        .data
                        .get("profile")
                        .and_then(|profile| profile.get("profile_id"))
                        .and_then(Value::as_str)
                        .filter(|id| token(id))
                        .map(str::to_owned),
                });
            }
            _ => return None,
        }
    }
    result
}

fn finished(result: Result<(), String>) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(reason) => Outcome::Failed(reason),
    }
}

/// Run a command to completion with setup's PATH. Output goes to a file, as
/// in the probe, so a background process cannot hold a pipe open.
fn run(command: &mut Command, path_env: &str) -> Result<(), String> {
    run_within(command, path_env, LIMIT)
}

fn run_within(command: &mut Command, path_env: &str, limit: Duration) -> Result<(), String> {
    let file =
        tempfile::tempfile().map_err(|_| "Setup could not create a temporary file.".to_owned())?;
    let output = |file: &std::fs::File| -> Result<Stdio, String> {
        file.try_clone()
            .map(Stdio::from)
            .map_err(|_| "Setup could not create a temporary file.".to_owned())
    };
    let mut child = command
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(output(&file)?)
        .stderr(output(&file)?)
        // Its own group, so a timeout stops the downloader and installer too.
        .process_group(0)
        .spawn()
        .map_err(|error| format!("It could not start: {error}."))?;
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            _ => {
                let group = rustix::process::Pid::from_child(&child);
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                let _ = child.kill();
                // A command that became root, as pkexec's does, can't be
                // stopped from here: it is reaped when it ends, not waited on.
                std::thread::spawn(move || child.wait());
                break None;
            }
        }
    };
    match status {
        Some(status) if status.success() => Ok(()),
        Some(_) => Err(explain(&last_line(&file))),
        None => Err("It took too long. If the installer is still running, wait for it to finish, then try again.".into()),
    }
}

/// The last meaningful line a failed command printed.
fn last_line(file: &std::fs::File) -> String {
    let length = file.metadata().map_or(0, |info| info.len());
    let start = length.saturating_sub(TAIL as u64);
    let mut bytes = vec![0; (length - start) as usize];
    let read = file.read_at(&mut bytes, start).unwrap_or(0);
    bytes.truncate(read);
    let text = String::from_utf8_lossy(&bytes);
    text.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.chars().take(TAIL).collect())
        .unwrap_or_default()
}

/// A failed command's explanation, in a sentence the window can show.
fn explain(line: &str) -> String {
    if line.is_empty() {
        return "It stopped with an error. Try again.".into();
    }
    let cut = line.chars().count() > 200;
    let mut line: String = line.chars().take(if cut { 199 } else { 200 }).collect();
    if cut {
        line.push('\u{2026}');
    }
    format!("It stopped with an error: {line}")
}

/// Shorten a path under the home folder to `~`.
pub fn home_relative(path: &Path) -> String {
    std::env::var_os("HOME")
        .and_then(|home| path.strip_prefix(home).ok())
        .map(|rest| format!("~/{}", rest.display()))
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_path() -> (tempfile::TempDir, String) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().display().to_string();
        (directory, format!("{path}:/usr/bin:/bin"))
    }

    /// The service's own fixtures, copied byte for byte.
    fn fixture(name: &str) -> serde_json::Value {
        serde_json::from_str(match name {
            "request" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../roster/src/profiles/setup/fixtures/setup-initialize.json"
            )),
            "step" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../roster/src/profiles/setup/fixtures/setup-event-step.json"
            )),
            "result" => include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../roster/src/profiles/setup/fixtures/setup-event-result.json"
            )),
            _ => unreachable!("{name}"),
        })
        .unwrap()
    }
    /// The request ID of the service's initialize fixture.
    const ID: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f70";

    /// A fake `agent-interface`: it keeps each request it is given and prints the
    /// next of `answers`, a result of `initialize` for [`ID`] each, or
    /// nothing for a lost answer, and exits as setup does for it.
    fn fake(answers: &[Option<(&str, &str, &str)>]) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        for (at, answer) in answers.iter().enumerate() {
            let printed = answer.map_or(String::new(), |(status, code, retry)| {
                let mut result = fixture("result");
                result["status"] = status.into();
                result["code"] = code.into();
                result["retry"] = retry.into();
                result["message"] = format!("the service says {code}").into();
                format!("{}\n{result}\n", fixture("step"))
            });
            std::fs::write(directory.path().join(format!("answer-{}", at + 1)), printed).unwrap();
            let exit = match answer {
                Some((_, "invalid_request", _)) => 2,
                Some(("completed", ..)) => 0,
                Some(("action_required", ..)) => 3,
                _ => 1,
            };
            std::fs::write(
                directory.path().join(format!("exit-{}", at + 1)),
                exit.to_string(),
            )
            .unwrap();
        }
        let script = directory.path().join("agent-interface");
        let root = directory.path().display();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n[ \"$1\" != --version ] || {{ echo 'agent-interface 0.5.5'; exit; }}\n\
                 [ \"$1 $2 $4\" = 'setup --file --jsonl' ] || exit 9\n\
                 /bin/cat \"$3\" >> '{root}/sent'; printf '\\n' >> '{root}/sent'\n\
                 n=$(($(/bin/cat '{root}/count' 2>/dev/null || echo 0) + 1)); echo $n > '{root}/count'\n\
                 /bin/cat '{root}/answer-'$n\n\
                 exit $(/bin/cat '{root}/exit-'$n)\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        // A test thread that forked while this one had the script open
        // keeps it open for writing until its child execs, and until then
        // running it fails with ETXTBSY. Wait a few seconds for one run to
        // start: it exits 9 at once, on arguments setup never takes.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match std::process::Command::new(&script).status() {
                Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) => {
                    assert!(
                        Instant::now() < deadline,
                        "the fake core stayed busy (ETXTBSY) for 5 s: {error}"
                    );
                    std::thread::yield_now()
                }
                started => {
                    assert_eq!(started.unwrap().code(), Some(9));
                    break;
                }
            }
        }
        (directory, script)
    }
    /// The requests the fake was given.
    fn sent(directory: &tempfile::TempDir) -> Vec<serde_json::Value> {
        std::fs::read_to_string(directory.path().join("sent"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn an_answer_its_exit_contradicts_is_asked_for_again() {
        let initialized = Some(("completed", "initialized", "none"));
        let (directory, core) = fake(&[initialized, initialized]);
        std::fs::write(directory.path().join("exit-1"), "1").unwrap();
        assert_eq!(run(&core, &mut Some(ID.into())), Ok(()));
        assert_eq!(sent(&directory).len(), 2);
        let answer = |status: &str, code: &str| Answer {
            status: status.into(),
            code: code.into(),
            message: String::new(),
            retry: "none".into(),
            profile: None,
        };
        for (status, code, exit) in [
            ("completed", "initialized", 0),
            ("failed", "installation_conflict", 1),
            ("failed", "invalid_request", 2),
            ("action_required", "runtime_missing", 3),
        ] {
            let answer = answer(status, code);
            assert!(answer.exits(Some(exit)), "{code}");
            assert!(!answer.exits(Some((exit + 1) % 4)), "{code}");
            assert!(!answer.exits(None), "{code}");
        }
        // A status this app doesn't know has no exit to match.
        assert!(answer("paused", "new_code").exits(Some(7)));
        assert!(answer("paused", "invalid_request").exits(Some(1)));
    }

    /// First run's setup of this computer, under the request `request` holds.
    fn run(core: &Path, request: &mut Option<String>) -> Result<(), String> {
        initialize_core(core, "/usr/bin:/bin", request, "Default", None).map(|_| ())
    }

    #[test]
    fn what_needs_the_person_is_said_and_not_sent_again() {
        for (status, code, retry) in [
            ("action_required", "runtime_missing", "same_request"),
            ("action_required", "profile_unavailable", "same_request"),
            ("failed", "installation_conflict", "none"),
            ("failed", "operator_required", "none"),
            // A retry this app doesn't know is no resend.
            ("action_required", "outcome_unknown", "later"),
            ("paused", "new_code", "none"),
        ] {
            let (directory, core) = fake(&[Some((status, code, retry))]);
            let said = run(&core, &mut Some(ID.into())).unwrap_err();
            assert!(said.contains(&format!("the service says {code}")), "{said}");
            assert_eq!(sent(&directory).len(), 1, "{code}");
        }
        // Lost every time: sent a bounded number of times, then said so;
        // Try again asks with the same request.
        let (directory, core) = fake(&[None, None, None]);
        let mut request = Some(ID.to_owned());
        assert_eq!(
            run(&core, &mut request),
            Err("Agent Interface Core's setup did not report a result.".into())
        );
        assert_eq!(sent(&directory).len(), 3);
        assert_eq!(request.as_deref(), Some(ID));
        // Then setup that can't start keeps that request for the next Try.
        assert!(run(Path::new("/nonexistent/agent-interface"), &mut request).is_err());
        assert_eq!(request.as_deref(), Some(ID));
        // Setup that never ran with a new request changed nothing: Try again
        // makes a new one.
        let mut request = None;
        assert!(run(Path::new("/nonexistent/agent-interface"), &mut request).is_err());
        assert_eq!(request, None);
    }

    /// A Mac without Homebrew was a dead end: the only way on was to install
    /// Homebrew first. With it, one click is enough whatever is wrong with ours.
    #[test]
    fn the_apps_tmux_that_cannot_be_used_leads_to_homebrew_only_where_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let brew = crate::desktop::tests::write_test_script(
            folder.path(),
            "brew",
            &format!(
                "#!/bin/sh\necho \"$*\" >>'{}/asked'\n",
                folder.path().display()
            ),
        );
        let hangs = || Placed::Failed("It doesn't run on this Mac.".into());
        let install = |own, brew| tmux_on_a_mac(own, brew, "/usr/bin:/bin");
        assert_eq!(
            install(hangs(), None),
            Outcome::Failed("It doesn't run on this Mac.".into())
        );
        assert_eq!(
            install(Placed::Usable("/ours".into()), Some(brew.clone())),
            Outcome::Done
        );
        assert!(!folder.path().join("asked").exists());
        assert_eq!(install(hangs(), Some(brew)), Outcome::Done);
        let asked = std::fs::read_to_string(folder.path().join("asked")).unwrap();
        assert_eq!(asked, "install tmux\n");
        // A build whose package brings none says what it always said.
        assert!(matches!(
            install(Placed::Nothing, None),
            Outcome::Failed(said) if said.contains("brew.sh")
        ));
    }

    #[test]
    fn a_core_that_misses_the_apps_tmux_is_too_old_for_it() {
        let (directory, core) =
            fake(&[Some(("action_required", "runtime_missing", "same_request"))]);
        let answer = directory.path().join("answer-1");
        let said = std::fs::read_to_string(&answer).unwrap();
        let said = said.replace("the service says runtime_missing", own_tmux::NO_TMUX);
        std::fs::write(&answer, said).unwrap();
        let ours = agent_interface_tmux::own::place().unwrap();
        let mut request = Some(ID.to_owned());
        assert_eq!(
            initialize_core(&core, "/usr/bin:/bin", &mut request, "Default", Some(&ours)),
            Err(own_tmux::CORE_TOO_OLD.into())
        );
        // Once Core is updated, Try again goes on with the same request.
        assert_eq!(request.as_deref(), Some(ID));
    }

    #[test]
    fn a_timeout_stops_what_the_installer_started() {
        let (directory, path) = temporary_path();
        let pid = directory.path().join("pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid.display());
        let outcome = run_within(
            Command::new("/bin/sh").args(["-c", &script]),
            &path,
            Duration::from_millis(500),
        );
        assert_eq!(
            outcome,
            Err("It took too long. If the installer is still running, wait for it to finish, then try again.".into())
        );
        let pid: i32 = std::fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        // The background sleep was in the installer's group, so it is gone.
        let deadline = Instant::now() + Duration::from_secs(5);
        while rustix::process::test_kill_process(pid).is_ok() {
            assert!(
                Instant::now() < deadline,
                "the installer's child kept running"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
