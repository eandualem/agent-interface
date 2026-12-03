use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use uzers::os::unix::UserExt;

use agent_interface_store::Error;

/// Find an existing library directory: explicit path, nonempty
/// `AGENT_INTERFACE_DATA_DIR`, then `agent-interface` in the XDG data directory.
///
/// Expands `~`/`~user` and resolves relative paths and symlinks without creating
/// anything. A missing directory is an error in this read-only phase. Paths are
/// kept as native OS strings, including non-UTF-8 Unix paths.
pub fn library_directory(explicit: Option<&Path>) -> Result<PathBuf, Error> {
    let path = library_location(explicit)?;
    path.canonicalize().map_err(|error| Error {
        path: path.join("layouts.db"),
        detail: error.to_string(),
    })
}

/// Find the library directory, creating it (0700, like the library itself)
/// when absent. First run makes its first profile before the workspace window
/// has created the library, and profile requests keep their journal inside it.
pub(crate) fn create_library_directory(explicit: Option<&Path>) -> Result<PathBuf, Error> {
    use std::os::unix::fs::DirBuilderExt;
    let path = library_location(explicit)?;
    let fail = |error: io::Error| Error {
        path: path.join("layouts.db"),
        detail: error.to_string(),
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)
        .map_err(fail)?;
    path.canonicalize().map_err(fail)
}

/// Select a library location before first-run creation; perform no writes.
pub(crate) fn library_location(explicit: Option<&Path>) -> Result<PathBuf, Error> {
    if explicit.is_none()
        && std::env::var_os("AGENT_INTERFACE_DATA_DIR").is_none_or(|value| value.is_empty())
        && let Some(config) = crate::desktop::settings_path()
        && let Some(directory) =
            crate::desktop::in_place_library(&config).map_err(|error| Error {
                path: config,
                detail: error.to_string(),
            })?
    {
        return Ok(directory);
    }
    resolve(explicit, &|name| std::env::var_os(name), &user_home)
}

/// Resolve the previous library location, including a folder whose ancestors
/// no longer exist. Resolution must preserve the spelling used to name its server.
pub(crate) fn former_library(path: &Path) -> io::Result<PathBuf> {
    validate_path_bytes(path)?;
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected the former library folder",
        ));
    }
    let expanded =
        expand_home(path, &|name| std::env::var_os(name), &user_home).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cannot resolve the former library's home directory",
            )
        })?;
    // The final folder may now be a compatibility symlink pointing at the
    // destination. Its original name is the legacy socket lookup key.
    validate_path_bytes(&expanded)?;
    let resolved = match (expanded.parent(), expanded.file_name()) {
        (Some(parent), Some(name)) => resolve_path(parent)?.join(name),
        _ => resolve_path(&expanded)?,
    };
    validate_path_bytes(&resolved)?;
    Ok(resolved)
}

pub(crate) fn user_home(name: Option<&OsStr>) -> Option<PathBuf> {
    let user = match name {
        Some(name) => uzers::get_user_by_name(name),
        None => uzers::get_user_by_uid(uzers::get_current_uid()),
    };
    user.map(|user| user.home_dir().to_owned())
}

/// Resolve the source socket before starting workers or clearing child context.
/// A nonempty explicit path takes precedence, then the invoking `TMUX` socket,
/// then `$TMUX_TMPDIR/tmux-UID/default` (`/tmp` when unset or empty).
///
/// Home, relative paths and symlinks are resolved without creating anything or
/// connecting to a server. The source may not exist yet. Keep this result for
/// the window's lifetime rather than re-reading launcher context on each poll.
pub fn source_socket(explicit: Option<&Path>) -> io::Result<PathBuf> {
    resolve_source(
        explicit,
        &|name| std::env::var_os(name),
        &user_home,
        uzers::get_current_uid(),
    )
}

fn resolve_source(
    explicit: Option<&Path>,
    env: &impl Fn(&str) -> Option<OsString>,
    user_home: &impl Fn(Option<&OsStr>) -> Option<PathBuf>,
    uid: u32,
) -> io::Result<PathBuf> {
    let selected = explicit
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_owned)
        .or_else(|| {
            let identity = env("TMUX")?;
            // Only the two rightmost commas delimit PID and session identity.
            // A socket path itself may contain commas, or native non-UTF-8 bytes.
            let socket = identity.as_bytes().rsplitn(3, |b| *b == b',').nth(2)?;
            (!socket.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(socket)))
        })
        .unwrap_or_else(|| {
            PathBuf::from(
                env("TMUX_TMPDIR")
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "/tmp".into()),
            )
            .join(format!("tmux-{uid}/default"))
        });
    let expanded = expand_home(&selected, env, user_home).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot resolve the home directory in the source socket path",
        )
    })?;
    resolve_path(&expanded)
}

fn resolve(
    explicit: Option<&Path>,
    env: &impl Fn(&str) -> Option<OsString>,
    user_home: &impl Fn(Option<&OsStr>) -> Option<PathBuf>,
) -> Result<PathBuf, Error> {
    let selected = explicit
        .map(Path::to_owned)
        .or_else(|| {
            env("AGENT_INTERFACE_DATA_DIR")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| {
            PathBuf::from(
                env("XDG_DATA_HOME")
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "~/.local/share".into()),
            )
            .join("agent-interface")
        });
    let expanded = expand_home(&selected, env, user_home).ok_or_else(|| Error {
        path: selected.join("layouts.db"),
        detail: "cannot resolve the home directory in the library path".into(),
    })?;
    resolve_path(&expanded)
        .and_then(|path| match path.canonicalize() {
            Ok(path) => Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path),
            Err(error) => Err(error),
        })
        .map_err(|error| Error {
            path: expanded.join("layouts.db"),
            detail: error.to_string(),
        })
}

const MAX_PATH_BYTES: usize = 4096;

fn excessive() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "path resolution exceeds its limit",
    )
}

fn validate_path_bytes(path: &Path) -> io::Result<()> {
    if path.as_os_str().len() > MAX_PATH_BYTES {
        return Err(excessive());
    }
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    Ok(())
}

pub(crate) fn resolve_path(path: &Path) -> io::Result<PathBuf> {
    // Bound initial copying and work after symlink expansion.
    const MAX_COMPONENTS: usize = 4096;
    validate_path_bytes(path)?;
    let mut components = 0;
    enum Pending {
        Path(PathBuf),
        SaveLink(PathBuf),
    }
    let mut result = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        std::env::current_dir()?
    };
    let mut pending = vec![Pending::Path(path.to_owned())];
    // None marks an active symlink; Some caches its resolved target. This avoids
    // recursion, repeated expansion and infinite loops.
    let mut links: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    while let Some(step) = pending.pop() {
        let path = match step {
            Pending::Path(path) => path,
            Pending::SaveLink(link) => {
                links.insert(link, Some(result.clone()));
                continue;
            }
        };
        let mut parts = path.components();
        while let Some(part) = parts.next() {
            components += 1;
            if components > MAX_COMPONENTS {
                return Err(excessive());
            }
            match part {
                Component::RootDir => result = PathBuf::from("/"),
                Component::ParentDir => {
                    result.pop();
                }
                Component::Normal(name) => {
                    result.push(name);
                    if result.as_os_str().len() > MAX_PATH_BYTES {
                        return Err(excessive());
                    }
                    if let Some(cached) = links.get(&result) {
                        if let Some(target) = cached {
                            result = target.clone();
                        }
                    } else {
                        let target = match std::fs::read_link(&result) {
                            Ok(target) => target,
                            Err(error) if error.raw_os_error() == Some(libc::ENAMETOOLONG) => {
                                return Err(error);
                            }
                            Err(_) => continue,
                        };
                        if target.as_os_str().len() > MAX_PATH_BYTES {
                            return Err(excessive());
                        }
                        let link = result.clone();
                        links.insert(link.clone(), None);
                        result.pop();
                        pending.push(Pending::Path(parts.as_path().to_owned()));
                        pending.push(Pending::SaveLink(link));
                        pending.push(Pending::Path(target));
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    // Library lookup canonicalizes this result to require an existing directory;
    // source lookup also accepts a socket that has not been created yet.
    Ok(result)
}

fn expand_home(
    path: &Path,
    env: &impl Fn(&str) -> Option<OsString>,
    user_home: &impl Fn(Option<&OsStr>) -> Option<PathBuf>,
) -> Option<PathBuf> {
    // "." components are dropped before the first component is expanded.
    let mut components = path.components().filter(|part| *part != Component::CurDir);
    let Some(Component::Normal(first)) = components.next() else {
        return Some(path.to_owned());
    };
    let Some(user) = first.as_bytes().strip_prefix(b"~") else {
        return Some(path.to_owned());
    };
    let home = if user.is_empty() {
        env("HOME").map(PathBuf::from).or_else(|| user_home(None))
    } else {
        user_home(Some(OsStr::from_bytes(user)))
    }?;
    // An explicitly empty HOME (or account home) means "/".
    let mut expanded = if home.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        home
    };
    expanded.extend(components);
    Some(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_preserves_the_former_folder_name_if_it_is_now_a_symlink() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().canonicalize().unwrap();
        let moved = root.join("moved");
        let former = root.join("former");
        std::fs::create_dir(&moved).unwrap();
        std::os::unix::fs::symlink(&moved, &former).unwrap();
        assert_eq!(former_library(&former).unwrap(), former);
        assert!(former_library(Path::new("bad\0name")).is_err());
        assert!(former_library(Path::new(&"x".repeat(MAX_PATH_BYTES + 1))).is_err());
        assert!(former_library(Path::new(&format!("~{}x", "/".repeat(MAX_PATH_BYTES)))).is_err());
    }

    #[test]
    fn library_is_in_the_data_directory_unless_the_environment_names_one() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let other = root.join("other");
        let mut env = HashMap::from([("XDG_DATA_HOME", root.as_os_str().to_owned())]);
        let locate = |env: &HashMap<&str, OsString>| {
            resolve(None, &|key| env.get(key).cloned(), &|_| None).unwrap()
        };
        assert_eq!(locate(&env), root.join("agent-interface"));
        env.insert("AGENT_INTERFACE_DATA_DIR", other.as_os_str().to_owned());
        assert_eq!(locate(&env), other);
    }

    #[test]
    fn first_run_creates_a_private_library_directory() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let missing = root.join("share/agent-interface");
        assert!(library_directory(Some(&missing)).is_err());
        assert_eq!(create_library_directory(Some(&missing)).unwrap(), missing);
        let mode = std::fs::metadata(&missing).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // An existing library is returned unchanged.
        assert_eq!(create_library_directory(Some(&missing)).unwrap(), missing);
    }

    #[test]
    fn excessive_saved_paths_are_rejected_before_resolution() {
        assert_eq!(
            resolve_path(Path::new(&"a/".repeat(2049)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn symlink_expansion_has_a_separate_component_budget() {
        let directory = tempfile::tempdir().unwrap();
        for n in 0..22 {
            let target = format!("{}link{}", "x/../".repeat(100), n + 1);
            std::os::unix::fs::symlink(target, directory.path().join(format!("link{n}"))).unwrap();
        }
        assert_eq!(
            resolve_path(&directory.path().join("link0"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn source_selection_uses_launcher_precedence_without_creating_a_socket() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let home = root.join("home");
        std::fs::create_dir(&home).unwrap();
        std::os::unix::fs::symlink(&home, root.join("alias")).unwrap();
        let mut settings = HashMap::<&str, OsString>::new();
        settings.insert("HOME", home.as_os_str().to_owned());
        settings.insert("TMUX_TMPDIR", root.as_os_str().to_owned());
        let inherited = root.join("server,with,commas");
        let mut identity = inherited.as_os_str().to_owned();
        identity.push(",123,4");
        settings.insert("TMUX", identity);
        let select = |explicit: Option<&Path>, settings: &HashMap<&str, OsString>| {
            resolve_source(explicit, &|name| settings.get(name).cloned(), &|_| None, 42)
        };
        assert_eq!(select(None, &settings).unwrap(), inherited);
        assert_eq!(select(Some(Path::new("")), &settings).unwrap(), inherited);
        assert_eq!(
            select(Some(Path::new("~/chosen")), &settings).unwrap(),
            home.join("chosen")
        );
        assert_eq!(
            select(Some(&root.join("alias/missing/socket")), &settings).unwrap(),
            home.join("missing/socket")
        );
        assert_eq!(
            select(Some(Path::new("relative-source")), &settings).unwrap(),
            std::env::current_dir().unwrap().join("relative-source")
        );
        settings.insert("TMUX", "malformed,identity".into());
        assert_eq!(
            select(None, &settings).unwrap(),
            root.join("tmux-42/default")
        );
        settings.insert("TMUX_TMPDIR", "".into());
        assert_eq!(
            select(None, &settings).unwrap(),
            Path::new("/tmp")
                .canonicalize()
                .unwrap()
                .join("tmux-42/default")
        );
        assert!(!inherited.exists());
        assert!(!home.join("chosen").exists());
        assert!(!home.join("missing").exists());
        assert!(!root.join("tmux-42").exists());
    }

    #[test]
    fn library_paths_follow_precedence_and_resolve_without_creating_directories() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let home = root.join("home");
        let default = home.join(".local/share/agent-interface");
        let xdg = root.join("data");
        let configured = root.join("configured library");
        let explicit = root.join("explicit library");
        let other = root.join("other");
        let raw = root.join(OsStr::from_bytes(b"library-\xff"));
        let target = root.join("nested/child");
        let sibling = root.join("nested/explicit library");
        for path in [
            &default,
            &xdg.join("agent-interface"),
            &configured,
            &explicit,
            &other,
            &target,
            &sibling,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let account_home = |name: Option<&OsStr>| match name {
            None => Some(home.clone()),
            Some(name) if name == "alice" => Some(other.clone()),
            _ => None,
        };
        let locate = |path: Option<&Path>, settings: &HashMap<&str, OsString>| {
            resolve(path, &|name| settings.get(name).cloned(), &account_home)
        };
        let mut settings = HashMap::new();
        assert_eq!(locate(None, &settings).unwrap(), default);
        settings.insert("XDG_DATA_HOME", xdg.into_os_string());
        assert_eq!(
            locate(None, &settings).unwrap(),
            root.join("data/agent-interface")
        );
        settings.insert(
            "AGENT_INTERFACE_DATA_DIR",
            configured.clone().into_os_string(),
        );
        assert_eq!(locate(None, &settings).unwrap(), configured);
        assert_eq!(locate(Some(&explicit), &settings).unwrap(), explicit);
        assert_eq!(library_directory(Some(&explicit)).unwrap(), explicit);
        settings.insert("AGENT_INTERFACE_DATA_DIR", "".into());
        settings.insert("XDG_DATA_HOME", "".into());
        settings.insert("HOME", home.clone().into_os_string());
        assert_eq!(locate(None, &settings).unwrap(), default);
        assert_eq!(
            locate(
                Some(Path::new("./~/.local/share/agent-interface")),
                &settings
            )
            .unwrap(),
            default
        );
        assert_eq!(locate(Some(Path::new("~alice")), &settings).unwrap(), other);
        assert!(locate(Some(Path::new("~missing-user")), &settings).is_err());
        assert_eq!(
            expand_home(&raw, &|name| settings.get(name).cloned(), &account_home).unwrap(),
            raw
        );
        // APFS rejects invalid UTF-8 filenames; Linux filesystems can retain them.
        #[cfg(target_os = "linux")]
        {
            std::fs::create_dir(&raw).unwrap();
            assert_eq!(locate(Some(&raw), &settings).unwrap(), raw);
        }
        let link = root.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(
            locate(Some(&link.join("../explicit library")), &settings).unwrap(),
            sibling
        );
        assert_eq!(
            locate(Some(Path::new("")), &settings).unwrap(),
            std::env::current_dir().unwrap().canonicalize().unwrap()
        );
        let missing = root.join("missing");
        assert_eq!(locate(Some(&missing), &settings).unwrap(), missing);
        assert!(library_directory(Some(&missing)).is_err());
        assert!(!missing.exists());
        assert_eq!(
            locate(Some(&missing.join("../explicit library")), &settings).unwrap(),
            explicit
        );
        assert_eq!(
            locate(
                Some(&missing.join("../link/../explicit library")),
                &settings
            )
            .unwrap(),
            sibling
        );
        assert!(!missing.exists());
        let indirect = root.join("indirect");
        std::os::unix::fs::symlink("missing/../nested/child", &indirect).unwrap();
        assert_eq!(locate(Some(&indirect), &settings).unwrap(), target);
        let cycle = root.join("cycle");
        std::os::unix::fs::symlink("cycle", &cycle).unwrap();
        assert!(locate(Some(&cycle), &settings).is_err());
        assert!(locate(Some(&root.join("bad\0/../explicit library")), &settings).is_err());
        settings.insert("HOME", "".into());
        assert_eq!(
            expand_home(
                Path::new("~/data"),
                &|name| settings.get(name).cloned(),
                &account_home
            )
            .unwrap(),
            Path::new("/data")
        );
    }
}
