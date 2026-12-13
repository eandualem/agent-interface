//! Start the native workspace and terminal window.

#![forbid(unsafe_code)]

use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::ExitCode,
};

const USAGE: &str = "Usage: agent-interface-desktop [--data-dir PATH]\n       agent-interface-desktop [--data-dir PATH] --reconnect-shells-from FORMER_FOLDER\n       agent-interface-desktop core-install COMMAND ...\n\nOpen saved workspaces. The installer runs core-install to install\nAgent Interface Core.\n";

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1).peekable();
    if arguments
        .next_if(|argument| argument == "core-install")
        .is_some()
    {
        return agent_interface_install::main(
            arguments,
            &agent_interface_roster::profiles::MINIMUM_CORE,
        );
    }
    match options(arguments) {
        Ok(Options::Open(directory)) => {
            if let Some(environment) = person_environment(std::env::vars_os()) {
                return reopen_as_person(environment);
            }
            if let Err(error) = agent_interface_app::desktop::run(directory) {
                eprintln!("agent-interface: {}", error.escape_debug());
                return ExitCode::FAILURE;
            }
        }
        Ok(Options::Reconnect(directory, former)) => {
            if let Err(error) =
                agent_interface_app::library::reconnect_shells_from(directory.as_deref(), &former)
            {
                eprintln!("agent-interface: {}", error.to_string().escape_debug());
                return ExitCode::FAILURE;
            }
        }
        Ok(Options::Help) => print!("{USAGE}"),
        Ok(Options::Version) => println!("agent-interface-desktop {}", env!("CARGO_PKG_VERSION")),
        Err(error) => {
            eprintln!("agent-interface: {}\n{USAGE}", error.escape_debug());
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// A window opened from an agent's shell would otherwise act as that agent:
/// the `agent-interface` CLI, Git and GitHub would see its restricted identity
/// and the agent's tmux server instead of the person's. Such a launch starts
/// again without the agent's session. `AGENT_INTERFACE_CORE_DIR` and
/// `TMUX_TMPDIR` stay, so a private test instance keeps its own Core and tmux
/// server, and desktop-owned `AGENT_INTERFACE_*` variables stay too. A launch
/// from the person's own shell keeps its environment.
fn person_environment(
    environment: impl Iterator<Item = (OsString, OsString)>,
) -> Option<Vec<(OsString, OsString)>> {
    let environment: Vec<_> = environment.collect();
    let from_agent = environment.iter().any(|(name, _)| core_session(name));
    from_agent.then(|| {
        environment
            .into_iter()
            .filter(|(name, _)| !agent_session(name))
            .collect()
    })
}

/// What only an agent's session carries, including surviving pre-0.5.0 agent
/// shells during upgrade. A person may set other Core variables, such as
/// `AGENT_INTERFACE_CORE_DATA_DIR`, in their own shell. Each marker is also
/// dropped, so the second start never finds a session to drop.
fn core_session(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        matches!(
            name,
            "AGENT_INTERFACE_CORE_AGENT"
                | "AGENT_INTERFACE_CORE_SOCKET"
                | "AGENT_INTERFACE_CORE_STATE_DIR"
                | "AGENT_INTERFACE_CORE_REGISTRATION_ID"
                | "AGENT_INTERFACE_CORE_LAUNCH_ID"
                | "BACKBONE_AGENT"
                | "BACKBONE_SOCKET"
                | "BACKBONE_STATE_DIR"
                | "BACKBONE_REGISTRATION_ID"
                | "BACKBONE_LAUNCH_ID"
        )
    })
}

fn agent_session(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    (name.starts_with("AGENT_INTERFACE_CORE_") && name != "AGENT_INTERFACE_CORE_DIR")
        || name.starts_with("BACKBONE_")
        || name.starts_with("GIT_CONFIG")
        || name.starts_with("AGENT_BROWSER_")
        || matches!(
            name,
            "TMUX"
                | "TMUX_PANE"
                | "GH_TOKEN"
                | "GH_ENTERPRISE_TOKEN"
                | "GITHUB_TOKEN"
                | "GITHUB_ENTERPRISE_TOKEN"
                | "GH_CONFIG_DIR"
                | "GIT_ASKPASS"
                | "SSH_AUTH_SOCK"
                | "SSH_ASKPASS"
                | "CLAUDE_CONFIG_DIR"
                | "CODEX_HOME"
        )
}

/// Replace this process with the same program and arguments in `environment`.
fn reopen_as_person(environment: Vec<(OsString, OsString)>) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let error = match std::env::current_exe() {
        Ok(program) => std::process::Command::new(program)
            .args(std::env::args_os().skip(1))
            .env_clear()
            .envs(environment)
            .exec(),
        Err(error) => error,
    };
    eprintln!("agent-interface: cannot start without the agent's session: {error}");
    ExitCode::FAILURE
}

#[derive(Debug, PartialEq, Eq)]
enum Options {
    Open(Option<PathBuf>),
    Reconnect(Option<PathBuf>, PathBuf),
    Help,
    Version,
}

fn options(mut arguments: impl Iterator<Item = OsString>) -> Result<Options, String> {
    use std::os::unix::ffi::OsStrExt;
    let mut directory = None;
    let mut former = None;
    while let Some(argument) = arguments.next() {
        if argument == "--help" || argument == "-h" {
            return Ok(Options::Help);
        }
        if argument == "--version" || argument == "-V" {
            return Ok(Options::Version);
        }
        if argument == "--reconnect-shells-from" && former.is_none() {
            former =
                Some(PathBuf::from(arguments.next().ok_or(
                    "--reconnect-shells-from needs the former library folder",
                )?));
        } else if argument == "--data-dir" {
            directory = Some(PathBuf::from(
                arguments.next().ok_or("--data-dir needs a path")?,
            ));
        } else if let Some(path) = argument.as_encoded_bytes().strip_prefix(b"--data-dir=") {
            directory = Some(PathBuf::from(std::ffi::OsStr::from_bytes(path)));
        } else {
            return Err(format!("unknown argument: {}", argument.to_string_lossy()));
        }
    }
    if let Some(path) = former {
        return Ok(Options::Reconnect(directory, path));
    }
    Ok(Options::Open(directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_drops_the_agent_session_it_was_opened_from() {
        let variables = |names: &[&str]| {
            names
                .iter()
                .map(|name| (OsString::from(name), OsString::from("value")))
                .collect::<Vec<_>>()
        };
        let kept = [
            "AGENT_INTERFACE_CORE_DIR",
            "AGENT_INTERFACE_DATA_DIR",
            "AGENT_INTERFACE_PROBE",
            "AGENT_INTERFACE_OBSERVE",
            "TMUX_TMPDIR",
            "HOME",
            "PATH",
            "GIT_EDITOR",
        ];
        let dropped = [
            "AGENT_INTERFACE_CORE_AGENT",
            "AGENT_INTERFACE_CORE_SOCKET",
            "AGENT_INTERFACE_CORE_REGISTRATION_ID",
            "AGENT_INTERFACE_CORE_STATE_DIR",
            "AGENT_INTERFACE_CORE_LAUNCH_ID",
            "AGENT_INTERFACE_CORE_PROFILE_ID",
            "AGENT_INTERFACE_CORE_DATA_DIR",
            "TMUX",
            "TMUX_PANE",
            "GH_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GH_CONFIG_DIR",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_PARAMETERS",
            "GIT_ASKPASS",
            "SSH_AUTH_SOCK",
            "SSH_ASKPASS",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "AGENT_BROWSER_SOCKET_DIR",
        ];
        let from_agent = variables(&[&kept[..], &dropped[..]].concat());
        let cleaned = person_environment(from_agent.into_iter());
        assert_eq!(cleaned, Some(variables(&kept)));
        // The second start keeps what it has.
        assert_eq!(person_environment(cleaned.unwrap().into_iter()), None);
        // Any one of the agent's session markers is enough.
        for marker in [
            "AGENT_INTERFACE_CORE_AGENT",
            "AGENT_INTERFACE_CORE_SOCKET",
            "AGENT_INTERFACE_CORE_STATE_DIR",
            "AGENT_INTERFACE_CORE_REGISTRATION_ID",
            "AGENT_INTERFACE_CORE_LAUNCH_ID",
        ] {
            let only = variables(&[marker, "HOME"]);
            assert_eq!(
                person_environment(only.into_iter()),
                Some(variables(&["HOME"])),
                "{marker}"
            );
        }
        // The person's own shell, even inside tmux with a GitHub token and
        // their own Core settings.
        let person = variables(&[
            "AGENT_INTERFACE_CORE_DIR",
            "AGENT_INTERFACE_CORE_DATA_DIR",
            "AGENT_INTERFACE_CORE_PROFILE_ID",
            "AGENT_INTERFACE_DATA_DIR",
            "TMUX",
            "GH_TOKEN",
            "HOME",
        ]);
        assert_eq!(person_environment(person.into_iter()), None);
    }

    #[test]
    fn a_window_drops_surviving_legacy_v042_agent_session_markers() {
        let variables = |names: &[&str]| {
            names
                .iter()
                .map(|name| (OsString::from(name), OsString::from("value")))
                .collect::<Vec<_>>()
        };
        let kept = ["AGENT_INTERFACE_CORE_DIR", "TMUX_TMPDIR", "HOME", "PATH"];
        let dropped = [
            "BACKBONE_AGENT",
            "BACKBONE_SOCKET",
            "BACKBONE_STATE_DIR",
            "BACKBONE_REGISTRATION_ID",
            "BACKBONE_LAUNCH_ID",
            "BACKBONE_PROFILE_ID",
            "BACKBONE_DIR",
            "GIT_CONFIG_GLOBAL",
            "GH_TOKEN",
            "TMUX",
            "TMUX_PANE",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
        ];
        let from_legacy_agent = variables(&[&kept[..], &dropped[..]].concat());
        let cleaned = person_environment(from_legacy_agent.into_iter());
        assert_eq!(cleaned, Some(variables(&kept)));
        assert_eq!(person_environment(cleaned.unwrap().into_iter()), None);
        for marker in [
            "BACKBONE_AGENT",
            "BACKBONE_SOCKET",
            "BACKBONE_STATE_DIR",
            "BACKBONE_REGISTRATION_ID",
            "BACKBONE_LAUNCH_ID",
        ] {
            let only = variables(&[marker, "GIT_CONFIG_GLOBAL", "HOME"]);
            assert_eq!(
                person_environment(only.into_iter()),
                Some(variables(&["HOME"])),
                "{marker}"
            );
        }
        // Non-session legacy variables in a person's own shell do not trigger cleanup.
        let person = variables(&["BACKBONE_DIR", "GIT_CONFIG_GLOBAL", "HOME"]);
        assert_eq!(person_environment(person.into_iter()), None);
    }
}
