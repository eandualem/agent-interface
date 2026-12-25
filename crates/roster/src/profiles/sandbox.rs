//! What a computer lacks for the agent sandbox, as `agent-interface sandbox
//! check --json` says. It looks at the machine as it is now, which the
//! running service may not have done since something changed: that one speaks
//! for itself ([`super::Health::cannot_confine`]).

use serde::Deserialize;

/// What has to happen after the command, for the sandbox to work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// The computer has to restart.
    RestartComputer,
    /// Nothing, or something this app doesn't know. That the service has to
    /// restart isn't read here: it says so itself.
    #[default]
    #[serde(other)]
    Nothing,
}

/// Which thing is missing, where this app has to know it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// A Git that agents can use.
    Git,
    /// Another one, or one that Core doesn't name.
    #[default]
    #[serde(other)]
    Other,
}

/// One thing the computer lacks, in Core's words.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Missing {
    /// Which one it is.
    #[serde(default)]
    pub what: What,
    /// What it is, in a few words.
    pub title: String,
    /// Why the sandbox needs it, and what adding it means.
    pub why: String,
}

/// One answer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Check {
    /// Whether a sandbox could be made.
    pub ready: bool,
    /// All that is missing.
    #[serde(default)]
    pub missing: Vec<Missing>,
    /// One line that adds all of it, for the person to run; none where Core
    /// knows no command for this system.
    #[serde(default)]
    pub command: Option<String>,
    /// What follows the command.
    #[serde(default)]
    pub then: Then,
}

impl Check {
    /// Read an answer, or none when it isn't one.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_core_may_name_things_this_app_does_not_know() {
        let check = Check::parse(
            br#"{"ready": false, "later": 1,
                "missing": [{"what": "a_later_thing", "title": "Example title", "why": "Example reason.",
                             "command": null, "needs_password": true}],
                "command": "one  && two \"three\"", "then": "a_later_word"}"#,
        )
        .unwrap();
        assert_eq!(
            check,
            Check {
                ready: false,
                missing: vec![Missing {
                    what: What::Other,
                    title: "Example title".into(),
                    why: "Example reason.".into(),
                }],
                command: Some("one  && two \"three\"".into()),
                then: Then::Nothing,
            }
        );
        assert_eq!(Check::parse(b"Example: no such command"), None);
    }
}
