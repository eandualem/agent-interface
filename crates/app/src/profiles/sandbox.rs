//! What this computer lacks for the agent sandbox, and restarting the service
//! once it has it. The command that adds what is missing is the person's to
//! run: nothing here does. All of it runs off the UI thread.

use super::{Client, Invocation};
use agent_interface_roster::profiles::{Connection, State, sandbox::Check};
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

/// Core really makes a sandbox to answer. The first start waits this long at
/// most.
const CHECK: Duration = Duration::from_secs(15);
/// The restart waits until the service answers.
const RESTART: Duration = Duration::from_secs(120);

impl Client {
    /// Ask Core whether this computer can sandbox an agent. None when that
    /// isn't known, as from a Core without the question.
    pub fn sandbox_check(&self) -> Option<Check> {
        let asked = ["sandbox", "check", "--json"];
        let (_, bytes) = self.output(&asked, None, &|| true, CHECK, true).ok()?;
        Check::parse(&bytes)
    }

    /// Restart Core's service on this computer. Returns whether it answers
    /// again.
    pub fn restart_service(&self) -> bool {
        let child = self
            .command()
            .args(["service", "restart"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        // Only this command is ever stopped, never what it started.
        let Ok(mut running) = child.map(Invocation) else {
            return false;
        };
        let deadline = Instant::now() + RESTART;
        while Instant::now() < deadline {
            match running.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return false,
            }
        }
        false
    }

    /// How many agents run on this computer, in every profile its service
    /// serves: the one of `connection`, and the others listed. None when one
    /// of them can't be read.
    pub fn agents_running(&self, connection: Option<&Connection>) -> Option<usize> {
        let count = |connection: &Connection| {
            let roster = connection.roster().ok()?;
            let here = roster.details.values().filter(|agent| {
                agent.online != Some(false)
                    && !agent
                        .machine
                        .as_ref()
                        .is_some_and(|machine| machine.is_remote(connection.identity()))
            });
            Some(here.count())
        };
        let mut running = connection.map_or(Some(0), count)?;
        for item in self.list(&|| true).ok()? {
            let counted = connection
                .is_some_and(|connection| connection.identity().profile_id == item.profile_id);
            if item.state == State::Ready && !counted {
                let profile = self.show(&item.profile_id, &|| true).ok()?;
                running += count(&profile.connect().ok()?)?;
            }
        }
        Some(running)
    }

    /// Core's own program, for a command a person runs in any terminal.
    pub fn program(&self) -> &Path {
        &self.executable
    }
}
