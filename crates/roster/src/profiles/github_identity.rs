//! Who agents act as on GitHub through Core's credential gate:
//! `GET` and `PUT /api/github/identity` for the profile's default, `PUT`
//! and `DELETE /api/github/identity/author` and `/pat` for the Git author
//! and the owner's token, an agent's `github` field in `GET /api/agents`,
//! `PUT` and `DELETE /api/agents/{name}/github-identity` for one agent set
//! apart from the default, and `github.identity.changed` and
//! `github.bot_setup.changed` on the push stream.
//!
//! In bot mode an agent acts as the profile's GitHub App, whose tokens GitHub
//! narrows to the agent's repositories. In personal mode it acts as the
//! owner's own account, with `GITHUB_TOKEN`. Core judges who may change
//! either and refuses with a message written for the person; the token is
//! never served.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Connection, Error, access::Failure, github_setup, successful};
use crate::{RESPONSE_LIMIT, views::encode};

const IDENTITY: &str = "/api/github/identity";
const AUTHOR: &str = "/api/github/identity/author";
const PAT: &str = "/api/github/identity/pat";

/// Who an agent's requests act as on GitHub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The profile's GitHub App, with tokens GitHub narrows to the agent.
    Bot,
    /// The owner's own account, with the profile's `GITHUB_TOKEN`.
    Personal,
    /// A mode this version does not know; never sent.
    #[serde(other)]
    Unknown,
}

/// The profile's choice of default: a mode, or automatic, which is bot when
/// the App is set up, else personal when the token is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// Chosen by the profile's credentials.
    Auto,
    /// Bot mode.
    Bot,
    /// Personal mode.
    Personal,
    /// A choice this version does not know; never sent.
    #[serde(other)]
    Unknown,
}

/// Where an agent's mode comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The profile's default.
    Default,
    /// The agent's own, set apart from the default.
    Override,
    /// A source this version does not know.
    #[serde(other)]
    Unknown,
}

/// The profile's default, and what it has to act with.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Identity {
    /// The mode agents take when none was set apart, even when its
    /// credential is missing; none only for automatic with neither
    /// credential.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub default_mode: Option<Mode>,
    /// The owner's choice.
    pub default_choice: Choice,
    /// Whether `GITHUB_TOKEN` is set; never what it is.
    pub personal_token_stored: bool,
    /// Whether the profile's GitHub App is set up and GitHub has not refused
    /// it.
    pub app_ready: bool,
    /// What GitHub last said of the App as a whole; none from a service
    /// before it was reported.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub app_state: Option<AppState>,
    /// The App's bot account, as GitHub verified it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub bot_login: Option<String>,
    /// Why the App can't be used, or its state can't be told.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub problem: Option<super::github_setup::Problem>,
    /// Whether the caller may change the default: the owner alone.
    pub can_change_default: bool,
    /// The name and email agents' commits carry; none while unset.
    #[serde(
        default,
        rename = "git_author",
        deserialize_with = "crate::lenient_object"
    )]
    pub author: Option<Author>,
    /// The owner's token, as far as it can be told without serving it; none
    /// from a service before it was reported.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub pat: Option<Pat>,
    /// Whether GitHub can be changed on this machine, which is the
    /// profile's home alone; none from a service before it said so.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub editable_here: Option<bool>,
    /// The profile's home machine, where GitHub is changed.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub home: Option<Home>,
    /// Whether device-flow sign-in is configured on this profile; `None` means
    /// unknown (older service or unreadable), never `false`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub sign_in_available: Option<bool>,
    /// Personal access token kinds Core supports, in Core's order.
    #[serde(default, deserialize_with = "token_kinds")]
    pub supported_token_kinds: Vec<TokenKind>,
    /// Classic token scopes Core asks for; applies to classic tokens only.
    #[serde(default, deserialize_with = "string_list")]
    pub required_scopes: Vec<String>,
    /// Fine-grained token permissions guidance for GitHub intake only;
    /// applies to fine-grained tokens only.
    #[serde(default, deserialize_with = "fine_grained")]
    pub fine_grained_permissions: Option<FineGrainedPermissions>,
}

/// One personal access token kind Core reports in `supported_token_kinds`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// Classic personal access token (`ghp_`), paired with `required_scopes`.
    Classic,
    /// Fine-grained personal access token (`github_pat_`), paired with
    /// `fine_grained_permissions`.
    FineGrained,
    /// A token kind name this version does not recognize, shown by name alone.
    Unknown(String),
}

/// Fine-grained personal access token permissions guidance from Core for
/// GitHub intake only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FineGrainedPermissions {
    /// Repository permissions (`name -> level`), as sent by Core.
    pub repository: BTreeMap<String, String>,
    /// Account permissions (`name -> level`), as sent by Core.
    pub account: BTreeMap<String, String>,
}

impl FineGrainedPermissions {
    /// Whether neither repository nor account lists any permission entries.
    pub fn is_empty(&self) -> bool {
        self.repository.is_empty() && self.account.is_empty()
    }
}

/// The name and email agents' commits carry.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Author {
    /// The author's name.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub name: String,
    /// The author's email.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub email: String,
}

/// What can be told of the owner's token; never what it is.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Pat {
    /// Whether one is stored.
    pub present: bool,
    /// When it was stored, as RFC 3339; none when Core can't tell, as for
    /// one put in its file by hand.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub set_at: Option<String>,
}

/// The profile's home machine. Core answers only while it is reachable.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Home {
    /// Its name, as shown.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub name: Option<String>,
}

/// What GitHub last said of the profile's App as a whole. Each of its
/// installations has its own state, and all of them suspended doesn't make
/// the App suspended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppState {
    /// No App is configured.
    None,
    /// Verified with GitHub.
    Connected,
    /// GitHub refused its credential.
    Refused,
    /// GitHub confirmed it was uninstalled.
    Uninstalled,
    /// GitHub confirmed it was suspended.
    Suspended,
    /// What GitHub said wasn't conclusive, or a state this version doesn't
    /// know.
    #[serde(other)]
    Unknown,
}

/// Who one agent acts as on GitHub. Core leaves it out while the
/// profile has no GitHub credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct AgentGitHub {
    /// Its mode, even when that mode's credential is missing.
    pub mode: Mode,
    /// Whether it is the profile's default or the agent's own.
    pub source: Source,
}

/// What one `github.identity.changed` frame, or the stream itself, asks to
/// read again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    /// The stream opened, or events were missed: read everything.
    Read,
    /// The profile's default, or what it comes to, changed.
    Profile,
    /// This agent's own mode was set or cleared.
    Agent(String),
    /// The GitHub App setup attempt changed: read it again.
    Setup,
}

impl Connection {
    /// The profile's default and its credentials. Runs on an I/O worker.
    pub fn github_identity(&self) -> Result<Identity, Error> {
        let response = self.response(IDENTITY, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)
    }

    /// Set the profile's default, the owner's alone, and say what Core
    /// holds now. A change Core made whose reply can't be read is still
    /// made: it answers none, and the caller reads the default again. Runs
    /// on an I/O worker.
    pub fn set_github_default(&self, choice: Choice) -> Result<Option<Identity>, Failure> {
        if choice == Choice::Unknown {
            return Err(Error::Invalid.into());
        }
        let response = self.send_change("PUT", IDENTITY, Some(json!({ "default": choice })))?;
        Ok(serde_json::from_slice(&response.body).ok())
    }

    /// Set the name and email agents' commits carry, on the profile's home
    /// alone. What Core holds afterwards is read again rather than taken
    /// from the reply. Runs on an I/O worker.
    pub fn set_github_author(&self, name: &str, email: &str) -> Result<(), github_setup::Failure> {
        let (name, email) = (name.trim(), email.trim());
        if [name, email]
            .iter()
            .any(|text| text.is_empty() || text.chars().any(char::is_control))
        {
            return Err(Error::Invalid.into());
        }
        self.setup_change("PUT", AUTHOR, Some(json!({ "name": name, "email": email })))?;
        Ok(())
    }

    /// Forget the Git author. Runs on an I/O worker.
    pub fn clear_github_author(&self) -> Result<(), github_setup::Failure> {
        self.setup_change("DELETE", AUTHOR, None)?;
        Ok(())
    }

    /// Store `token` as the owner's own, on the profile's home alone. Runs
    /// on an I/O worker.
    pub fn set_github_pat(&self, token: &str) -> Result<(), github_setup::Failure> {
        // A copied token often ends with a line break.
        let token = token.trim();
        if !super::secrets::is_value(token) {
            return Err(Error::Invalid.into());
        }
        self.setup_change("PUT", PAT, Some(json!({ "value": token })))?;
        Ok(())
    }

    /// Remove the owner's token. Runs on an I/O worker.
    pub fn clear_github_pat(&self) -> Result<(), github_setup::Failure> {
        self.setup_change("DELETE", PAT, None)?;
        Ok(())
    }

    /// Set the agent `name` apart from the profile's default with `mode`, or
    /// return it to the default with none, and say what it acts as now.
    /// Runs on an I/O worker.
    pub fn set_agent_github(&self, name: &str, mode: Option<Mode>) -> Result<AgentGitHub, Failure> {
        if !crate::valid_agent(name) || mode == Some(Mode::Unknown) {
            return Err(Error::Invalid.into());
        }
        let path = format!("/api/agents/{}/github-identity", encode(name));
        let response = match mode {
            Some(mode) => self.send_change("PUT", &path, Some(json!({ "mode": mode })))?,
            None => self.send_change("DELETE", &path, None)?,
        };
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Follow `github.identity.changed` on the push stream until `cancel` is
    /// stopped, calling `changed` with each. No cursor is kept: a stream
    /// that is opened again starts with [`Changed::Read`].
    ///
    /// A service without the stream is `Unsupported`. A stream that ends
    /// while live is an error. Blocks its caller, which is an I/O worker of
    /// its own, waking directly on `cancel` without idle polling.
    pub fn watch_github_identity_with_cancel(
        &self,
        cancel: &crate::StreamCancel,
        changed: &mut dyn FnMut(Changed),
    ) -> Result<(), Error> {
        self.watch_frames(
            "/api/stream?kinds=github.identity.changed,github.bot_setup.changed,resync",
            cancel,
            &mut |kind, data| {
                if let Some(change) = change(kind, data) {
                    changed(change);
                }
            },
        )
    }
}

/// What a frame asks to read again; a frame of another kind asks nothing.
fn change(kind: &[u8], data: &[u8]) -> Option<Changed> {
    #[derive(Deserialize)]
    struct Frame {
        #[serde(default, deserialize_with = "crate::lenient")]
        agent: Option<String>,
    }
    Some(match kind {
        b"hello" | b"resync" => Changed::Read,
        b"github.identity.changed" => match serde_json::from_slice::<Frame>(data) {
            Ok(Frame { agent: Some(agent) }) => Changed::Agent(agent),
            Ok(Frame { agent: None }) => Changed::Profile,
            Err(_) => Changed::Read,
        },
        b"github.bot_setup.changed" => Changed::Setup,
        _ => return None,
    })
}

fn token_kinds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<TokenKind>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    Ok(items
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| match s {
            "classic" => TokenKind::Classic,
            "fine_grained" => TokenKind::FineGrained,
            other => TokenKind::Unknown(other.to_owned()),
        })
        .collect())
}

fn string_list<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    Ok(items
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .collect())
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| {
            let level = v.as_str()?.trim();
            (!k.trim().is_empty() && !level.is_empty()).then(|| (k.clone(), level.to_owned()))
        })
        .collect()
}

fn fine_grained<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<FineGrainedPermissions>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let Some(obj) = value.as_object() else {
        return Ok(None);
    };
    Ok(Some(FineGrainedPermissions {
        repository: string_map(obj.get("repository")),
        account: string_map(obj.get("account")),
    }))
}

#[cfg(test)]
mod tests;
