//! Start the native workspace and terminal window.

#![forbid(unsafe_code)]

use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::ExitCode,
};

const USAGE: &str = "Usage: agent-interface [--data-dir PATH]\n       agent-interface [--data-dir PATH] --reconnect-shells-from FORMER_FOLDER\n       agent-interface [--data-dir PATH] artifact publish FILE.html --title TITLE [--author NAME]\n       agent-interface backbone-install COMMAND ...\n\nOpen saved workspaces, or publish a self-contained HTML artifact to the\nlibrary without opening a window. The installer runs backbone-install to\ninstall Agent Backbone.\n";

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1).peekable();
    if arguments
        .next_if(|argument| argument == "backbone-install")
        .is_some()
    {
        return agent_interface_install::main(
            arguments,
            &agent_interface_roster::profiles::MINIMUM_BACKBONE,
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
        Ok(Options::Artifact {
            directory,
            file,
            title,
            author,
        }) => {
            match agent_interface_app::artifacts::publish(
                directory.as_deref(),
                &file,
                &title,
                &author,
            ) {
                Ok(entry) => println!(
                    "{}",
                    serde_json::to_string(&entry).expect("artifact metadata")
                ),
                Err(error) => {
                    eprintln!("agent-interface: {}", error.to_string().escape_debug());
                    return ExitCode::FAILURE;
                }
            }
        }
        Ok(Options::Version) => println!("agent-interface {}", env!("CARGO_PKG_VERSION")),
        Err(error) => {
            eprintln!("agent-interface: {}\n{USAGE}", error.escape_debug());
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// A window opened from an agent's shell would otherwise act as that agent:
/// the `backbone` program, Git and GitHub would see its restricted identity
/// and the agent's tmux server instead of the person's. Such a launch starts
/// again without the agent's session. `BACKBONE_DIR` and `TMUX_TMPDIR` stay,
/// so a private test instance keeps its own Backbone and tmux server. A
/// launch from the person's own shell keeps its environment.
fn person_environment(
    environment: impl Iterator<Item = (OsString, OsString)>,
) -> Option<Vec<(OsString, OsString)>> {
    let environment: Vec<_> = environment.collect();
    let from_agent = environment.iter().any(|(name, _)| backbone_session(name));
    from_agent.then(|| {
        environment
            .into_iter()
            .filter(|(name, _)| !agent_session(name))
            .collect()
    })
}

/// What only an agent's session carries. A person may set other Backbone
/// variables, such as `BACKBONE_DATA_DIR`, in their own shell. Each is also
/// dropped, so the second start never finds a session to drop.
fn backbone_session(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        matches!(
            name,
            "BACKBONE_AGENT"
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
    (name.starts_with("BACKBONE_") && name != "BACKBONE_DIR")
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
    Artifact {
        directory: Option<PathBuf>,
        file: PathBuf,
        title: String,
        author: String,
    },
    Help,
    Version,
}

fn options(mut arguments: impl Iterator<Item = OsString>) -> Result<Options, String> {
    use std::os::unix::ffi::OsStrExt;
    let mut directory = None;
    let mut former = None;
    let (mut artifact, mut title, mut author) = (None, None, None);
    while let Some(argument) = arguments.next() {
        if argument == "--help" || argument == "-h" {
            return Ok(Options::Help);
        }
        if argument == "--version" || argument == "-V" {
            return Ok(Options::Version);
        }
        if argument == "artifact" && artifact.is_none() {
            if arguments.next().as_deref() != Some(std::ffi::OsStr::new("publish")) {
                return Err("artifact requires publish FILE.html --title TITLE".into());
            }
            artifact = Some(PathBuf::from(
                arguments.next().ok_or("artifact publish requires a file")?,
            ));
        } else if argument == "--title" || argument == "--author" {
            let value = arguments
                .next()
                .and_then(|value| value.into_string().ok())
                .ok_or("--title and --author require UTF-8 text")?;
            if argument == "--title" {
                title = Some(value);
            } else {
                author = Some(value);
            }
        } else if argument == "--reconnect-shells-from" && former.is_none() {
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
        if artifact.is_some() || title.is_some() || author.is_some() {
            return Err("Choose either shell recovery or artifact publication".into());
        }
        return Ok(Options::Reconnect(directory, path));
    }
    if let Some(file) = artifact {
        return Ok(Options::Artifact {
            directory,
            file,
            title: title.ok_or("artifact publish requires --title")?,
            author: author
                .or_else(|| std::env::var("BACKBONE_AGENT").ok())
                .unwrap_or_else(|| "local".into()),
        });
    }
    if title.is_some() || author.is_some() {
        return Err("--title and --author require artifact publish".into());
    }
    Ok(Options::Open(directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_paths_and_diagnostics_do_not_need_a_terminal() {
        let parse = |args: &[&str]| options(args.iter().map(OsString::from));
        assert_eq!(parse(&[]), Ok(Options::Open(None)));
        assert_eq!(parse(&["--help"]), Ok(Options::Help));
        assert_eq!(parse(&["--version"]), Ok(Options::Version));
        for args in [
            vec!["--data-dir", "library with spaces"],
            vec!["--data-dir=library with spaces"],
        ] {
            assert_eq!(
                parse(&args),
                Ok(Options::Open(Some("library with spaces".into())))
            );
        }
        assert!(parse(&["--data-dir"]).is_err());
        assert!(parse(&["--unknown"]).is_err());
    }

    #[test]
    fn a_window_drops_the_agent_session_it_was_opened_from() {
        let variables = |names: &[&str]| {
            names
                .iter()
                .map(|name| (OsString::from(name), OsString::from("value")))
                .collect::<Vec<_>>()
        };
        let kept = ["BACKBONE_DIR", "TMUX_TMPDIR", "HOME", "PATH", "GIT_EDITOR"];
        let dropped = [
            "BACKBONE_AGENT",
            "BACKBONE_SOCKET",
            "BACKBONE_REGISTRATION_ID",
            "BACKBONE_STATE_DIR",
            "BACKBONE_LAUNCH_ID",
            "BACKBONE_PROFILE_ID",
            "BACKBONE_DATA_DIR",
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
            "BACKBONE_AGENT",
            "BACKBONE_SOCKET",
            "BACKBONE_STATE_DIR",
            "BACKBONE_REGISTRATION_ID",
            "BACKBONE_LAUNCH_ID",
        ] {
            let only = variables(&[marker, "HOME"]);
            assert_eq!(
                person_environment(only.into_iter()),
                Some(variables(&["HOME"])),
                "{marker}"
            );
        }
        // The person's own shell, even inside tmux with a GitHub token and
        // their own Backbone settings.
        let person = variables(&[
            "BACKBONE_DIR",
            "BACKBONE_DATA_DIR",
            "BACKBONE_PROFILE_ID",
            "TMUX",
            "GH_TOKEN",
            "HOME",
        ]);
        assert_eq!(person_environment(person.into_iter()), None);
    }

    #[test]
    fn artifact_publication_keeps_the_library_and_author_explicit() {
        let parse = |args: &[&str]| options(args.iter().map(OsString::from));
        assert_eq!(
            parse(&[
                "--data-dir",
                "library",
                "artifact",
                "publish",
                "report.html",
                "--title",
                "A report",
                "--author",
                "worker",
            ]),
            Ok(Options::Artifact {
                directory: Some("library".into()),
                file: "report.html".into(),
                title: "A report".into(),
                author: "worker".into(),
            })
        );
        assert!(parse(&["artifact", "publish", "report.html"]).is_err());
        assert!(parse(&["--title", "A report"]).is_err());
    }
}
