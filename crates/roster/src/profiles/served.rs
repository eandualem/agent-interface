//! Profiles as the Rust service lists them: one entry per profile, tagged by
//! its state, with the owner-only socket as the credential.

use super::{
    Accounts, AddError, Binding, Error, Failure, Identity, Item, Profile, State, Tmux,
    unused::InTheWay, valid_id, validate_item,
};
use base64::Engine as _;
use serde::Deserialize;
use std::{
    fs::File,
    io::Read,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::PermissionsExt,
    },
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Machine {
    id: String,
}

#[derive(Deserialize)]
struct VerifiedMachine {
    id: String,
    #[serde(default, deserialize_with = "crate::lenient")]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Reference {
    Socket,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Entry {
    Serving {
        protocol_version: u32,
        profile_id: String,
        display_name: String,
        instance_id: String,
        machine: Machine,
        socket: PathBuf,
        tmux_socket: PathBuf,
        #[serde(rename = "credential_reference")]
        _credential: Reference,
        #[serde(default, deserialize_with = "accounts")]
        accounts: Option<Accounts>,
        #[serde(default, deserialize_with = "flag")]
        home: Option<bool>,
        #[serde(default, deserialize_with = "flag")]
        unused: Option<bool>,
        #[serde(default, deserialize_with = "in_the_way")]
        unused_but_for: Vec<InTheWay>,
        #[serde(default, deserialize_with = "names")]
        signed_in: Vec<String>,
    },
    Failed {
        profile_id: String,
        display_name: Option<String>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        code: Option<Failure>,
        #[serde(default, deserialize_with = "accounts")]
        accounts: Option<Accounts>,
        #[serde(default, deserialize_with = "flag")]
        home: Option<bool>,
    },
    /// Kept but not served without Pro, including a joined main that has lost coverage.
    Inactive {
        profile_id: String,
        display_name: Option<String>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default, deserialize_with = "text")]
        code: Option<String>,
        #[serde(default, deserialize_with = "accounts")]
        accounts: Option<Accounts>,
        #[serde(default, deserialize_with = "flag")]
        home: Option<bool>,
    },
    /// A state this app does not know; such a profile is not offered.
    #[serde(other)]
    Unknown,
}

/// Whose accounts, where a value of the wrong type reads as not given.
/// `Entry` is internally tagged, so its fields arrive buffered and
/// `crate::lenient`, which needs the raw JSON, can't read them.
fn accounts<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Accounts>, D::Error> {
    // Only a string names a value: `{"own": null}` would otherwise decode
    // as the enum variant it names.
    Ok(match serde_json::Value::deserialize(deserializer)? {
        value @ serde_json::Value::String(_) => serde_json::from_value(value).ok(),
        _ => None,
    })
}

/// A string field, where a value of another type reads as not given.
fn text<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => Some(text),
        _ => None,
    })
}

/// A flag, where a value of another type reads as not given.
fn flag<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?.as_bool())
}

/// Names to show, where anything that is no plain name reads as not given.
fn names<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let names = value.as_array().into_iter().flatten();
    Ok(names
        .filter_map(|name| name.as_str())
        .filter(|name| crate::is_one_line(name))
        .map(str::to_owned)
        .collect())
}

/// What alone stands in the way. A code this app doesn't know may be use, and a
/// value of another form says nothing, so either leaves nothing of it.
fn in_the_way<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<InTheWay>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let codes = value.as_array().into_iter().flatten();
    let known = codes.map(|code| match code.as_str() {
        Some("terminal") => Some(InTheWay::Terminal),
        Some("busy") => Some(InTheWay::Busy),
        _ => None,
    });
    Ok(known.collect::<Option<_>>().unwrap_or_default())
}

impl Entry {
    fn profile(self) -> Result<Option<Profile>, Error> {
        let mut locked = false;
        let mut free = (false, Vec::new(), Vec::new());
        let (profile_id, display_name, binding, reason, failure, accounts, home) = match self {
            Self::Unknown => return Ok(None),
            Self::Inactive {
                profile_id,
                display_name,
                reason,
                code,
                accounts,
                home,
            } => {
                // Only Pro locks a profile; another reason is a failure to serve it.
                locked = code.as_deref() == Some("pro_required");
                let name = display_name.unwrap_or_else(|| profile_id.clone());
                let reason = reason.filter(|reason| crate::is_one_line(reason));
                let failure = (!locked).then_some(Failure::Other);
                (profile_id, name, None, reason, failure, accounts, home)
            }
            Self::Failed {
                profile_id,
                display_name,
                reason,
                code,
                accounts,
                home,
            } => {
                let name = display_name.unwrap_or_else(|| profile_id.clone());
                // A sentence that can't be shown as given is no reason.
                let reason = reason.filter(|reason| crate::is_one_line(reason));
                (profile_id, name, None, reason, code, accounts, home)
            }
            Self::Serving {
                protocol_version,
                profile_id,
                display_name,
                instance_id,
                machine,
                socket,
                tmux_socket,
                accounts,
                home,
                unused,
                unused_but_for,
                signed_in,
                ..
            } => {
                free = (unused == Some(true), unused_but_for, signed_in);
                if protocol_version != 2 {
                    return Err(Error::Unsupported);
                }
                if !valid_id(&instance_id)
                    || !valid_id(&machine.id)
                    || !socket.is_absolute()
                    || !tmux_socket.is_absolute()
                {
                    return Err(Error::Invalid);
                }
                let binding = Binding {
                    installation_id: machine.id.clone(),
                    lifecycle_id: machine.id,
                    socket,
                    tmux: Tmux {
                        socket_path: tmux_socket,
                    },
                    instance: instance_id,
                };
                (
                    profile_id,
                    display_name,
                    Some(binding),
                    None,
                    None,
                    accounts,
                    home,
                )
            }
        };
        let item = Item {
            profile_id,
            display_name,
            state: if binding.is_some() {
                State::Ready
            } else if locked {
                State::Locked
            } else {
                State::Failed
            },
            reason,
            failure,
            accounts: accounts.unwrap_or_default(),
            home,
            unused: free.0,
            in_the_way: free.1,
            signed_in: free.2,
        };
        validate_item(&item)?;
        Ok(Some(Profile { item, binding }))
    }
}

pub(super) fn list(bytes: &[u8]) -> Result<Vec<Item>, Error> {
    #[derive(Deserialize)]
    struct Catalog {
        profiles: Vec<Entry>,
    }
    /// What the earlier Agent Interface Core's `profiles list` writes.
    #[derive(Deserialize)]
    struct Earlier {
        #[serde(rename = "schema_version")]
        _schema: u32,
        #[serde(rename = "items")]
        _items: Vec<serde::de::IgnoredAny>,
    }
    let catalog: Catalog = object(bytes).map_err(|error| match object::<Earlier>(bytes) {
        Ok(_) => Error::Earlier,
        Err(_) => error,
    })?;
    let mut items = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for entry in catalog.profiles {
        if let Some(profile) = entry.profile()? {
            if !ids.insert(profile.item.profile_id.clone()) {
                return Err(Error::Invalid);
            }
            items.push(profile.item);
        }
    }
    Ok(items)
}

pub(super) fn show(bytes: &[u8]) -> Result<Profile, Error> {
    let entry: Entry = object(bytes)?;
    entry.profile()?.ok_or(Error::Unsupported)
}

/// Local machine metadata observed during `/api/profile` verification.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct LocalMachine {
    /// The run of the service that said all of this.
    pub instance: String,
    pub name: Option<String>,
    /// Whether it said that it is the profile's home. Only a plain `true` does.
    pub home: bool,
    /// Whether the connected Core listed `document_streams_v1` in
    /// `GET /api/profile`'s `capabilities`.
    pub document_streams_listed: bool,
    /// Whether it listed `review_runs_v1` there.
    pub reviews_listed: bool,
    /// Whether it listed `conversations_changed_v1` there.
    pub conversations_changed_listed: bool,
    /// Whether it listed `runtime_extras_v1` there.
    pub runtime_extras_listed: bool,
    /// Whether it listed `development_access_v1` there.
    pub development_access_listed: bool,
    /// Whether it listed `swarm_access_v1` there.
    pub swarm_access_listed: bool,
    /// Whether it listed `swarm_access_running_v1` there.
    pub swarm_access_running_listed: bool,
    /// Whether it listed `preview_browsers_v1` there.
    pub preview_browsers_listed: bool,
    /// Whether it listed `browser_handover_v1` there.
    pub browser_handovers_listed: bool,
    /// Whether it listed `browser_release_expected_holder_v1` there.
    pub browser_release_holders_listed: bool,
    /// Whether it listed `browser_grants_registration_v1` there.
    pub browser_grants_registration_listed: bool,
    /// Whether it listed `agent_start_restart_registration_v1` there, as only a
    /// profile's home does.
    pub start_registration_listed: bool,
    /// Whether it listed `swarm_preflight_v1` there.
    pub swarm_preflight_listed: bool,
    pub runtime_skills_listed: bool,
    /// Whether it listed `setup_agent_mode_v1` there.
    pub setup_agent_mode_listed: bool,
    /// Whether it listed `code_conversations_v1` there; none where it did not and did
    /// not say either that it is the home, which alone lists what the profile has.
    pub code_conversations: Option<bool>,
    /// Whether it listed `terminal_registration_v1` there, as a joined machine
    /// does for itself.
    pub terminal_registration_listed: bool,
    /// Whether it listed `home_moves_v1` there, as a joined machine does too.
    pub home_moves_listed: bool,
    /// Whether this home listed `default_account_switch_v1`.
    pub default_account_switch_listed: bool,
}

/// The reply must come from the expected profile and machine and, when
/// connecting, from the service run that the entry just read named. The
/// service is new at each start, so later checks leave its run out.
pub(super) fn verify(
    bytes: &[u8],
    expected: &Identity,
    instance: Option<&str>,
) -> Result<LocalMachine, Error> {
    #[derive(Deserialize)]
    struct Reply {
        protocol_version: u32,
        profile_id: String,
        instance_id: String,
        machine: VerifiedMachine,
        #[serde(default, deserialize_with = "crate::lenient")]
        home: Option<bool>,
        #[serde(default, deserialize_with = "crate::lenient")]
        capabilities: Option<Vec<String>>,
    }
    let reply: Reply = object(bytes)?;
    if reply.protocol_version != 2 {
        return Err(Error::Unsupported);
    }
    if reply.profile_id != expected.profile_id
        || reply.machine.id != expected.installation_id
        || instance.is_some_and(|instance| reply.instance_id != instance)
    {
        return Err(Error::BindingMismatch);
    }
    let name = reply
        .machine
        .name
        .map(|name| crate::profiles::setup::one_line(&name))
        .filter(|name| !name.is_empty());
    let capabilities = reply.capabilities.unwrap_or_default();
    let listed = |token: &str| capabilities.iter().any(|cap| cap == token);
    let home = reply.home == Some(true);
    Ok(LocalMachine {
        instance: reply.instance_id,
        name,
        home,
        document_streams_listed: listed("document_streams_v1"),
        reviews_listed: listed("review_runs_v1"),
        conversations_changed_listed: listed("conversations_changed_v1"),
        runtime_extras_listed: listed("runtime_extras_v1"),
        development_access_listed: listed("development_access_v1"),
        swarm_access_listed: listed("swarm_access_v1"),
        swarm_access_running_listed: listed("swarm_access_running_v1"),
        preview_browsers_listed: listed("preview_browsers_v1"),
        browser_handovers_listed: listed("browser_handover_v1"),
        browser_release_holders_listed: listed("browser_release_expected_holder_v1"),
        browser_grants_registration_listed: listed("browser_grants_registration_v1"),
        start_registration_listed: listed("agent_start_restart_registration_v1"),
        swarm_preflight_listed: listed("swarm_preflight_v1"),
        runtime_skills_listed: listed("runtime_skills_v1"),
        setup_agent_mode_listed: listed("setup_agent_mode_v1"),
        code_conversations: if listed("code_conversations_v1") {
            Some(true)
        } else {
            home.then_some(false)
        },
        terminal_registration_listed: listed("terminal_registration_v1"),
        home_moves_listed: listed("home_moves_v1"),
        default_account_switch_listed: listed("default_account_switch_v1"),
    })
}

/// Decode the JSON object `bytes`. Derived structs also accept a
/// positional array, which the service never writes.
fn object<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.trim_ascii_start().first() != Some(&b'{') {
        return Err(Error::Invalid);
    }
    serde_json::from_slice(bytes).map_err(|_| Error::Invalid)
}

/// The service's bounds for one skill folder: the bytes of its files, its
/// files and directories, how deep a file lies and how long its path is.
const SKILL_BYTES: usize = 50 * 1024 * 1024;
const SKILL_ENTRIES: usize = 2_000;
const SKILL_DEPTH: usize = 16;
const SKILL_PATH_BYTES: usize = 1024;

/// The body that adds the skill folder at `path` for every agent: the service
/// takes the files themselves, read here, under the folder's own name. A
/// `.git` entry, links and special files are not sent, as with its own
/// command. Reading stops at the first of the service's bounds it crosses.
pub(super) fn skill(path: &Path) -> Result<serde_json::Value, AddError> {
    use rustix::fs::{Mode, OFlags};
    let root = path.canonicalize().map_err(unreadable)?;
    let name = root.file_name().and_then(|name| name.to_str());
    let name = name.ok_or(Error::Invalid)?;
    // The resolved path names no link, so one put there since is refused.
    let opened = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let top =
        rustix::fs::open(&root, opened, Mode::empty()).map_err(|error| unreadable(error.into()))?;
    let mut reading = Reading::default();
    reading.walk(top.as_fd(), "", 1)?;
    reading.files.sort();
    let files: Vec<_> = reading
        .files
        .into_iter()
        .map(|(path, mode, content)| {
            serde_json::json!({"path": path, "mode": mode, "content_base64": content})
        })
        .collect();
    Ok(serde_json::json!({
        "name": name,
        "tags": ["all"],
        "replace": false,
        "actor": "app",
        "files": files,
    }))
}

fn unreadable(error: std::io::Error) -> AddError {
    AddError::Refused(format!("The folder cannot be read: {error}"))
}

fn refused(reason: &str) -> AddError {
    AddError::Refused(reason.to_owned())
}

/// What has been read of a skill folder, held to the service's bounds.
#[derive(Default)]
struct Reading {
    /// Each file's path in the folder, permission bits and Base64 content.
    files: Vec<(String, u32, String)>,
    entries: usize,
    bytes: usize,
}

impl Reading {
    /// Read the open directory `directory`, at `prefix` in the folder, whose
    /// entries lie `depth` names deep. Every entry is opened relative to its
    /// directory and never through a link, so one replaced by a link since
    /// it was listed is left out, not followed out of the folder.
    fn walk(
        &mut self,
        directory: BorrowedFd<'_>,
        prefix: &str,
        depth: usize,
    ) -> Result<(), AddError> {
        use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};
        use rustix::io::Errno;
        let failed = |error: Errno| unreadable(error.into());
        for entry in Dir::read_from(directory).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b".." | b".git") {
                continue;
            }
            let Ok(name) = name.to_str() else {
                return Err(refused(
                    "A name in the folder is not UTF-8, which the store cannot keep.",
                ));
            };
            let kind = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                Err(Errno::NOENT) => continue,
                Err(error) => return Err(failed(error)),
            };
            if !matches!(kind, FileType::Directory | FileType::RegularFile) {
                continue;
            }
            self.entries += 1;
            if self.entries > SKILL_ENTRIES {
                return Err(refused("The skill folder has more than 2,000 entries."));
            }
            let path = format!("{prefix}{name}");
            if kind == FileType::Directory {
                if depth >= SKILL_DEPTH {
                    return Err(refused("The skill folder is nested too deeply."));
                }
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                match openat(directory, name, flags, Mode::empty()) {
                    Ok(child) => self.walk(child.as_fd(), &format!("{path}/"), depth + 1)?,
                    // Gone, or replaced by a link or a file, since it was listed.
                    Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR) => {}
                    Err(error) => return Err(failed(error)),
                }
                continue;
            }
            if path.len() > SKILL_PATH_BYTES {
                return Err(refused("A file's path in the skill folder is too long."));
            }
            // Without waiting on a pipe put in the file's place.
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let mut file = match openat(directory, name, flags, Mode::empty()) {
                Ok(file) => File::from(file),
                Err(Errno::NOENT | Errno::LOOP) => continue,
                Err(error) => return Err(failed(error)),
            };
            let metadata = file.metadata().map_err(unreadable)?;
            if !metadata.is_file() {
                continue;
            }
            // One byte past the room left shows the folder is too large.
            let room = SKILL_BYTES - self.bytes;
            let mut content = Vec::new();
            (&mut file)
                .take(room as u64 + 1)
                .read_to_end(&mut content)
                .map_err(unreadable)?;
            if content.len() > room {
                return Err(refused("The skill folder holds more than 50 MB."));
            }
            self.bytes += content.len();
            self.files.push((
                path,
                metadata.permissions().mode() & 0o777,
                base64::engine::general_purpose::STANDARD.encode(content),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn serving(profile_id: &str) -> serde_json::Value {
        json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": "0.3.0",
            "profile_id": profile_id,
            "display_name": "Work",
            "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
            "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"},
            "socket": "/run/profile/api.sock",
            "tmux_socket": "/run/profile/tmux.sock",
            "credential_reference": {"type": "socket"}
        })
    }

    #[test]
    fn served_list_and_verify_classify_states_detect_earlier_schema_and_reject_mismatches() {
        // list handles serving, inactive(pro_required -> Locked), inactive(other -> Failed),
        // failed(with sanitized/dropped control reason), and skips unknown states.
        let catalog = json!({
            "profiles": [
                serving("p-ready"),
                {"state": "inactive", "profile_id": "p-locked", "display_name": "Extra", "code": "pro_required", "reason": "Needs Pro"},
                {"state": "inactive", "profile_id": "p-inact", "display_name": null, "code": "paused", "reason": "bad\nline"},
                {"state": "failed", "profile_id": "p-fail", "display_name": "Broken", "reason": "Socket missing"},
                {"state": "future_state", "profile_id": "p-future"}
            ]
        });
        let items = list(&serde_json::to_vec(&catalog).unwrap()).unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].state, State::Ready);
        assert_eq!(items[1].state, State::Locked);
        assert_eq!(items[1].reason.as_deref(), Some("Needs Pro"));
        assert_eq!(items[2].state, State::Failed);
        assert_eq!(items[2].display_name, "p-inact");
        assert_eq!(items[2].reason, None); // control chars dropped
        assert_eq!(items[3].state, State::Failed);
        assert_eq!(items[3].reason.as_deref(), Some("Socket missing"));

        // Duplicate profile IDs in catalog are rejected.
        let dup = json!({"profiles": [serving("p-dup"), serving("p-dup")]});
        assert_eq!(
            list(&serde_json::to_vec(&dup).unwrap()).err(),
            Some(Error::Invalid)
        );

        // Legacy schema (`schema_version` + `items`) reports Error::Earlier; positional arrays are rejected.
        assert_eq!(
            list(br#"{"schema_version": 1, "items": []}"#).err(),
            Some(Error::Earlier)
        );
        assert_eq!(list(br#"[]"#).err(), Some(Error::Invalid));

        // show rejects unknown state as Unsupported and relative sockets as Invalid.
        assert_eq!(
            show(br#"{"state":"future_state"}"#).err(),
            Some(Error::Unsupported)
        );
        let mut rel = serving("p-rel");
        rel["socket"] = json!("relative.sock");
        assert_eq!(
            show(&serde_json::to_vec(&rel).unwrap()).err(),
            Some(Error::Invalid)
        );

        // verify checks protocol_version, profile_id, machine.id, optional instance_id, and sanitizes machine name.
        let expected = Identity {
            profile_id: "p-ready".into(),
            installation_id: "5f2c9e0d1b7a4e38".into(),
            lifecycle_id: "5f2c9e0d1b7a4e38".into(),
        };
        let reply = json!({
            "protocol_version": 2,
            "profile_id": "p-ready",
            "instance_id": "inst-1",
            "machine": {"id": "5f2c9e0d1b7a4e38", "name": "My\nLaptop"}
        });
        let local = verify(
            &serde_json::to_vec(&reply).unwrap(),
            &expected,
            Some("inst-1"),
        )
        .unwrap();
        assert_eq!(local.name.as_deref(), Some("My Laptop"));
        assert_eq!(
            verify(
                &serde_json::to_vec(&reply).unwrap(),
                &expected,
                Some("inst-other")
            ),
            Err(Error::BindingMismatch)
        );
        // Without instance pin (later reconnect), a new instance_id is accepted.
        assert!(verify(&serde_json::to_vec(&reply).unwrap(), &expected, None).is_ok());
    }

    #[test]
    fn skill_reads_sorted_regular_files_skips_git_and_symlinks_and_enforces_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("my-skill");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join(".git/config"), b"ignored").unwrap();
        std::fs::write(root.join("z.txt"), b"last").unwrap();
        std::fs::write(root.join("sub/m.txt"), b"middle").unwrap();
        std::fs::write(root.join("a.txt"), b"first").unwrap();
        std::os::unix::fs::symlink(root.join("a.txt"), root.join("link.txt")).unwrap();

        let payload = skill(&root).unwrap();
        assert_eq!(payload["name"], "my-skill");
        let files = payload["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths, vec!["a.txt", "sub/m.txt", "z.txt"]);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(files[0]["content_base64"].as_str().unwrap())
                .unwrap(),
            b"first"
        );

        // Nesting beyond SKILL_DEPTH (16) is refused.
        let mut deep = dir.path().join("too-deep");
        for i in 0..=SKILL_DEPTH {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        assert!(matches!(
            skill(&dir.path().join("too-deep")),
            Err(AddError::Refused(msg)) if msg.contains("nested too deeply")
        ));
    }

    #[test]
    fn verify_records_capabilities_only_for_exact_tokens() {
        let fixture = include_bytes!("../views/fixtures/profile-capabilities.json");
        let expected = Identity {
            profile_id: "0190c3a2b4d87e1fa2b3c4d5e6f70812".into(),
            installation_id: "5f2c9e0d1b7a4e38".into(),
            lifecycle_id: "5f2c9e0d1b7a4e38".into(),
        };
        let local = verify(fixture, &expected, Some("0190c3a2c1107a3b8c9d0e1f2a3b4c5d")).unwrap();
        assert!(local.document_streams_listed);
        assert!(!local.runtime_skills_listed);
        let current = include_bytes!("../views/fixtures/profile-capabilities-sprint-b.json");
        let current = verify(current, &expected, Some("0190c3a2c1107a3b8c9d0e1f2a3b4c5d")).unwrap();
        assert!(current.document_streams_listed && current.runtime_skills_listed);
        assert_eq!(local.name.as_deref(), Some("laptop"));
        assert_eq!(
            verify(fixture, &expected, Some("other-instance")),
            Err(Error::BindingMismatch)
        );

        let base: serde_json::Value = serde_json::from_slice(fixture).unwrap();
        let mut without = base.clone();
        without.as_object_mut().unwrap().remove("capabilities");
        assert!(
            !verify(
                &serde_json::to_vec(&without).unwrap(),
                &expected,
                Some("0190c3a2c1107a3b8c9d0e1f2a3b4c5d"),
            )
            .unwrap()
            .document_streams_listed
        );

        for value in [
            json!([]),
            json!(["conversation_body_refs_v1"]),
            json!(["document_streams_v2", "runtime_skills_v2"]),
            json!(null),
            json!("document_streams_v1"),
            json!({"document_streams_v1": true}),
            json!(["document_streams_v1", "runtime_skills_v1", 7]),
        ] {
            let mut reply = base.clone();
            reply["capabilities"] = value;
            let local = verify(
                &serde_json::to_vec(&reply).unwrap(),
                &expected,
                Some("0190c3a2c1107a3b8c9d0e1f2a3b4c5d"),
            )
            .unwrap();
            assert!(!local.document_streams_listed && !local.runtime_skills_listed);
            assert!(!local.setup_agent_mode_listed);
        }
        let mut reply = base;
        reply["capabilities"] = json!(["setup_agent_mode_v1"]);
        let local = verify(&serde_json::to_vec(&reply).unwrap(), &expected, None).unwrap();
        assert!(local.setup_agent_mode_listed && !local.document_streams_listed);
        assert!(!local.conversations_changed_listed);
        reply["capabilities"] = json!(["conversations_changed_v1"]);
        let local = verify(&serde_json::to_vec(&reply).unwrap(), &expected, None).unwrap();
        assert!(local.conversations_changed_listed && !local.setup_agent_mode_listed);
    }

    #[test]
    fn verify_records_runtime_extras_only_for_their_own_token() {
        let expected = Identity {
            profile_id: "0190c3a2b4d87e1fa2b3c4d5e6f70812".into(),
            installation_id: "5f2c9e0d1b7a4e38".into(),
            lifecycle_id: "5f2c9e0d1b7a4e38".into(),
        };
        let listed = |fixture: &[u8]| {
            let local = verify(fixture, &expected, None).unwrap();
            (local.document_streams_listed, local.runtime_extras_listed)
        };
        assert_eq!(
            listed(include_bytes!(
                "access/fixtures/profile-capabilities-sprint-ac.json"
            )),
            (true, true)
        );
        assert_eq!(
            listed(include_bytes!(
                "../views/fixtures/profile-capabilities.json"
            )),
            (true, false)
        );
    }
}
