//! Starting this computer's Agent Interface Core service from setup or a workspace.
//! These requests block and run on a worker.

use crate::profiles::{Availability, Client, Error};
use agent_interface_roster::{
    joining::Machine,
    profiles::{
        MINIMUM_CORE,
        setup::service::{Action, Event, Outcome},
    },
};
use std::{
    os::unix::fs::FileExt,
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

mod notice;
mod recovery;
pub(super) use notice::Notice;
pub(super) use recovery::Watch;

/// Whether `core --version` reports an Agent Interface Core older than
/// [`MINIMUM_CORE`]. Unreadable, non-zero, timed-out, or up-to-date answers
/// return `None` so setup is sent all the same. Blocks; call on a worker.
pub(super) fn too_old(core: &Path, path_env: &str) -> Option<String> {
    // Output goes to a file, not a pipe: a background child started by a
    // wrapper can keep a pipe open forever or fill a pipe buffer, whereas a
    // regular file never blocks writes or reads.
    let file = tempfile::tempfile().ok()?;
    let mut child = Command::new(core)
        .arg("--version")
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(file.try_clone().ok()?)
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut stdout = vec![0; 1024];
    let mut length = 0;
    while length < stdout.len() {
        match file.read_at(&mut stdout[length..], length as u64) {
            Ok(0) => break,
            Ok(read) => length += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    stdout.truncate(length);
    let said = String::from_utf8(stdout).ok()?;
    let token = said
        .trim()
        .strip_prefix("agent-interface ")?
        .split_whitespace()
        .next()?;
    let version = token.parse().ok()?;
    if MINIMUM_CORE > version {
        Some(super::profile_picker::core_too_old(version, core))
    } else {
        None
    }
}

// Setup runs independently of the workspace windows. Reserve the service
// before the last check, so an overlapping request cannot queue a stale start.
static STARTING: Mutex<Vec<Machine>> = Mutex::new(Vec::new());

struct Starting(Option<Machine>);

impl Starting {
    fn reserve(client: &Client) -> Result<Self, String> {
        let machine = client.machine();
        if let Some(here) = &machine {
            let mut active = STARTING.lock().unwrap();
            if active.contains(here) {
                return Err("Agent Interface Core is already starting.".into());
            }
            active.push(here.clone());
        }
        Ok(Self(machine))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(here) = &self.0 {
            STARTING.lock().unwrap().retain(|other| other != here);
        }
    }
}

/// The request Try again sends as it was, while Core says the same one may
/// follow. Its action stays with its ID, which is that request's alone.
pub(super) type Kept = Option<(Action, String)>;

fn fresh(action: Action) -> (Action, String) {
    (action, uuid::Uuid::now_v7().simple().to_string())
}

/// Only the temporary update reply promises that Core will be back by itself.
pub(super) fn update_message(
    status: &str,
    code: Option<&str>,
    retry: Option<&str>,
    message: Option<&str>,
) -> Option<String> {
    match (status, code, retry) {
        ("action_required", Some("upgrade_in_progress"), Some("same_request")) => Some(
            message
                .filter(|line| !line.is_empty())
                .unwrap_or(
                    "Agent Interface Core is being updated or restarted. Try again in a moment.",
                )
                .to_owned(),
        ),
        _ => None,
    }
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) enum StartError {
    Updating(String),
    TooOld(String),
    Failed(String),
}

/// Setup already decided to start, including on a fresh computer.
pub(super) fn start(client: &Client, kept: &mut Kept) -> Result<(), StartError> {
    if let Some(line) = too_old(client.program(), &client.path_env()) {
        return Err(StartError::TooOld(line));
    }
    let _starting = Starting::reserve(client).map_err(StartError::Failed)?;
    send(client, kept).map_err(|failure| {
        let reason = match failure {
            Failure::Unanswered(Error::TimedOut) => {
                "Agent Interface Core's setup took too long and was stopped.".into()
            }
            Failure::Unanswered(Error::Unavailable) => {
                "Agent Interface Core's setup could not start.".into()
            }
            Failure::Unanswered(_) => {
                "Agent Interface Core's setup did not report a result.".into()
            }
            Failure::Refused(event) => {
                let code = event.code.as_deref();
                let message = event.message.as_deref();
                if let Some(line) =
                    update_message(&event.status, code, event.retry.as_deref(), message)
                {
                    return StartError::Updating(line);
                }
                let reason = message.or(code).unwrap_or_default();
                format!("Agent Interface Core's setup stopped: {reason}")
            }
        };
        StartError::Failed(reason)
    })
}

fn start_if_stopped(client: &Client, kept: &mut Kept) -> Result<Availability, String> {
    let _starting = Starting::reserve(client)?;
    match client.service_availability(&|| true) {
        Availability::Stopped => {}
        Availability::TooOld(version) => {
            return Err(super::profile_picker::core_too_old(
                version,
                client.program(),
            ));
        }
        now => return Ok(now),
    }
    // An update can have been taken back since its version was read.
    if let Some(line) = too_old(client.program(), &client.path_env()) {
        return Err(line);
    }
    send(client, kept).map_err(|failure| match failure {
        Failure::Unanswered(Error::TimedOut) => {
            "Agent Interface Core took too long to answer the start request.".into()
        }
        Failure::Unanswered(Error::Unavailable) => {
            "Agent Interface Core couldn't be started.".into()
        }
        Failure::Unanswered(_) => "Agent Interface Core didn't report whether it started.".into(),
        Failure::Refused(event) => {
            let code = event.code.as_deref();
            let message = event.message.as_deref();
            if let Some(line) = update_message(&event.status, code, event.retry.as_deref(), message)
            {
                return line;
            }
            let reason = message.or(code).unwrap_or_default();
            format!("Agent Interface Core couldn't be started. {reason}")
        }
    })?;
    Ok(Availability::Listening)
}

enum Failure {
    Unanswered(Error),
    Refused(Event),
}

fn send(client: &Client, kept: &mut Kept) -> Result<(), Failure> {
    let (action, id) = kept.get_or_insert_with(|| fresh(Action::Start));
    let event = client.service(*action, id).map_err(Failure::Unanswered)?;
    match event.outcome {
        Some(Outcome::Answers) => {
            *kept = None;
            Ok(())
        }
        Some(Outcome::Stopped) | None => {
            if event.retry.as_deref() != Some("same_request") {
                *kept = None;
            }
            Err(Failure::Refused(event))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{profile_picker, tests::write_test_script};

    #[test]
    fn too_old_checks_version_against_minimum_core() {
        let dir = tempfile::tempdir().unwrap();
        let fake = |name: &str, body: &str| write_test_script(dir.path(), name, body);
        let old = fake("old", "#!/bin/sh\necho 'agent-interface 0.5.8'\n");
        let extra = fake(
            "extra",
            "#!/bin/sh\necho 'agent-interface 0.5.8 (abc123)'\n",
        );
        let current = fake("current", "#!/bin/sh\necho 'agent-interface 0.5.9'\n");
        let newer = fake("newer", "#!/bin/sh\necho 'agent-interface 0.6.0'\n");
        let unreadable = fake("unreadable", "#!/bin/sh\necho 'agent-interface unknown'\n");
        let failing = fake(
            "failing",
            "#!/bin/sh\necho 'agent-interface 0.5.8'; exit 1\n",
        );

        assert_eq!(
            too_old(&old, "/usr/bin:/bin"),
            Some(profile_picker::core_too_old("0.5.8", &old))
        );
        assert_eq!(
            too_old(&extra, "/usr/bin:/bin"),
            Some(profile_picker::core_too_old("0.5.8", &extra))
        );
        assert_eq!(too_old(&current, "/usr/bin:/bin"), None);
        assert_eq!(too_old(&newer, "/usr/bin:/bin"), None);
        assert_eq!(too_old(&unreadable, "/usr/bin:/bin"), None);
        assert_eq!(too_old(&failing, "/usr/bin:/bin"), None);

        // A wrapper whose background child inherits stdout must not block reading --version.
        let pid_file = dir.path().join("child.pid");
        let inherited = fake(
            "inherited",
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > '{}'\necho 'agent-interface 0.5.8'\n",
                pid_file.display(),
            ),
        );
        let started = Instant::now();
        let result = too_old(&inherited, "/usr/bin:/bin");
        if let Ok(pid) = std::fs::read_to_string(&pid_file)
            && let Ok(raw) = pid.trim().parse::<i32>()
            && let Some(pid) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        assert_eq!(
            result,
            Some(profile_picker::core_too_old("0.5.8", &inherited))
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A terminal may find another program by that name, or none.
    #[test]
    fn the_core_that_was_checked_is_the_one_to_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let body = "#!/bin/sh\necho 'agent-interface 0.5.8'\n";
        let spaced = dir.path().join("a b");
        std::fs::create_dir(&spaced).unwrap();
        for (folder, quote) in [(dir.path(), ""), (spaced.as_path(), "'")] {
            let core = write_test_script(folder, "agent-interface", body);
            let line = too_old(&core, "/usr/bin:/bin").unwrap();
            let command = format!("`{quote}{}{quote} upgrade`", core.display());
            assert!(line.contains(&command), "{line}");
        }
    }

    #[test]
    fn start_stops_older_core_before_sending_and_preserves_kept() {
        let dir = tempfile::tempdir().unwrap();
        let sent = dir.path().join("sent");
        let version = dir.path().join("version");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = --version ]; then /bin/cat '{}'; exit 0; fi\n\
             /bin/cat \"$3\" >> '{}'; echo >> '{}'\n\
             id=$(sed 's/.*\"request_id\":\"\\([0-9a-f]*\\)\".*/\\1/' \"$3\")\n\
             printf '{{\"schema_version\":4,\"request_id\":\"%s\",\"seq\":1,\"type\":\"result\",\"action\":\"start_service\",\"status\":\"completed\",\"code\":\"service_running\",\"message\":\"\",\"data\":{{}},\"completed_steps\":[],\"retry\":\"none\"}}\\n' \"$id\"\n",
            version.display(),
            sent.display(),
            sent.display(),
        );
        let core = write_test_script(dir.path(), "agent-interface", &script);
        let too_old = profile_picker::core_too_old("0.5.8", &core);
        let client = Client::for_test(
            core,
            dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );

        std::fs::write(&version, "agent-interface 0.5.8\n").unwrap();
        let mut kept: Kept = None;
        assert_eq!(
            start(&client, &mut kept),
            Err(StartError::TooOld(too_old.clone()))
        );
        assert_eq!(kept, None);
        assert!(!sent.exists());

        let saved = Some((Action::Start, "019a8f3e7c2b7d4e9a1f2b3c4d5e6f74".into()));
        let mut kept = saved.clone();
        assert_eq!(start(&client, &mut kept), Err(StartError::TooOld(too_old)));
        assert_eq!(kept, saved);
        assert!(!sent.exists());

        // On an unreadable version, setup is sent all the same.
        std::fs::write(&version, "agent-interface unknown\n").unwrap();
        assert_eq!(start(&client, &mut kept), Ok(()));
        assert_eq!(kept, None);
        assert!(sent.exists());
    }
}
