mod binding;

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

/// Locate the server owning an exact ordinary session in a resolved library.
///
/// Pass the absolute result of [`super::library_directory`]. The socket is
/// selected by the library's saved binding, in a directory of the current
/// UID. That directory must be a real directory owned by that UID, with no
/// group or other permissions. Missing directories or sessions return None. A
/// bounded read-only query checks the socket without starting a server or
/// attaching a client. Call on a worker; socket existence alone does not
/// establish session ownership.
pub fn existing_shell_socket(
    resolved_directory: &Path,
    leaf_id: &str,
) -> io::Result<Option<PathBuf>> {
    select_socket(existing_library_socket(resolved_directory)?, leaf_id, false)
}

/// The library's existing ordinary-shell socket and its session names, or
/// None when no server is registered. One bounded read-only query lists every
/// session, so a caller checking many leaves pays it once. A query failure is
/// returned, not treated as an empty list.
pub fn existing_shell_sessions(
    resolved_directory: &Path,
) -> io::Result<Option<(PathBuf, Vec<String>)>> {
    let Some(socket) = existing_library_socket(resolved_directory)? else {
        return Ok(None);
    };
    let sessions = agent_interface_tmux::discovery::read_sessions(&socket)?;
    Ok(Some((socket, sessions)))
}

fn existing_library_socket(resolved_directory: &Path) -> io::Result<Option<PathBuf>> {
    let uid = uzers::get_current_uid();
    lookup_in(&socket_directory(uid)?, uid, resolved_directory)
}

fn require_absolute(library: &Path) -> io::Result<()> {
    if !library.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a resolved library path",
        ));
    }
    Ok(())
}

fn lookup_in(root: &Path, uid: u32, resolved_directory: &Path) -> io::Result<Option<PathBuf>> {
    require_absolute(resolved_directory)?;
    if !private_socket_directory(root, uid)? {
        return Ok(None);
    }
    let Some(key) = binding::lookup(root, resolved_directory)? else {
        return Ok(None);
    };
    existing_socket_in(root, uid, &format!("{key}-terminals.sock"))
}

/// Refresh the recorded location and marker of a registered shell server
/// whose library has moved on the same filesystem.
pub(super) fn remember_server(library: &Path) -> io::Result<()> {
    let uid = uzers::get_current_uid();
    let root = socket_directory(uid)?;
    if private_socket_directory(&root, uid)? {
        binding::bind(&root, library, binding::Use::Open)?;
    }
    Ok(())
}

fn saved_leaves(model: &agent_interface_model::Layout) -> Vec<String> {
    model
        .workspaces
        .iter()
        .flat_map(|space| &space.tabs)
        .flat_map(|tab| tab.tree.leaves())
        .map(|leaf| leaf.id.clone())
        .collect()
}

fn read_leaves(library: &Path) -> io::Result<Vec<String>> {
    let document = agent_interface_store::Store::open(library)
        .and_then(|store| store.load())
        .map_err(io::Error::other)?;
    Ok(saved_leaves(document.model()))
}

/// Reconnect a moved library to its registered shell server, using the former
/// folder supplied by its owner. Only an existing saved session can be recovered.
pub fn reconnect_shells_from(directory: Option<&Path>, former: &Path) -> io::Result<()> {
    let library = super::library_directory(directory).map_err(io::Error::other)?;
    let former = super::location::former_library(former)?;
    let uid = uzers::get_current_uid();
    let root = socket_directory(uid)?;
    if !private_socket_directory(&root, uid)? {
        return Err(io::Error::other("No ordinary shell servers found"));
    }
    binding::bind(&root, &library, binding::Use::Recover(&former))?;
    Ok(())
}

/// What a test process's registry folder is named by: short, as the path of
/// every socket in it is limited.
#[cfg(test)]
pub(crate) const TEST_REGISTRY: &str = "ai-t-";

/// The current user's shell-server registry, in the folder tmux itself keeps
/// its sockets in: `$TMUX_TMPDIR`, or `/tmp` when that is unset or empty. Unit
/// tests use a folder of their own, so a test never records a temporary
/// library in the person's registry. It starts absent, as on a new account.
fn socket_directory(uid: u32) -> io::Result<PathBuf> {
    #[cfg(test)]
    {
        let _ = uid;
        // A new private folder per test process, so no run reads another's registry.
        static TESTS: std::sync::LazyLock<agent_interface_test_support::ProcessDir> =
            std::sync::LazyLock::new(|| {
                use agent_interface_test_support::{process_dir, short_temp_dir};
                process_dir(short_temp_dir(), TEST_REGISTRY).expect("test registry folder")
            });
        Ok(TESTS.path().join("r"))
    }
    #[cfg(not(test))]
    registry_in(std::env::var_os("TMUX_TMPDIR"), uid)
}

/// Bytes a Unix socket path may hold, its closing NUL included.
const SOCKET_PATH_LIMIT: usize =
    size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path);

/// The registry under the given `TMUX_TMPDIR` value. A relative folder, or one
/// too long for the registry's socket paths, is refused here, before any shell
/// starts.
fn registry_in(tmux_tmpdir: Option<OsString>, uid: u32) -> io::Result<PathBuf> {
    let base = PathBuf::from(
        tmux_tmpdir
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "/tmp".into()),
    );
    if !base.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "TMUX_TMPDIR is {}, which is not an absolute folder, so shell servers \
                 cannot start. Set it to an absolute folder, or unset it to use /tmp.",
                base.display()
            ),
        ));
    }
    let registry = base.join(format!("agent-interface-{uid}"));
    // The longest socket name has a 32-character key.
    let longest = registry
        .join(format!("{}-terminals.sock", "0".repeat(32)))
        .as_os_str()
        .len();
    if longest >= SOCKET_PATH_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "TMUX_TMPDIR is too long for shell servers: their socket paths would be \
                 {longest} bytes, and this system allows {}. Set it to a shorter absolute \
                 folder, or unset it to use /tmp.",
                SOCKET_PATH_LIMIT - 1
            ),
        ));
    }
    Ok(registry)
}

fn select_socket(
    candidate: Option<PathBuf>,
    leaf_id: &str,
    for_creation: bool,
) -> io::Result<Option<PathBuf>> {
    let session = ordinary_session(leaf_id).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Invalid saved shell identity")
    })?;
    let Some(socket) = candidate else {
        return Ok(None);
    };
    // A query failure is not evidence that the session is absent. Explicit
    // creation must not turn an unavailable server into a second shell.
    let sessions = agent_interface_tmux::discovery::read_sessions(&socket)?;
    Ok((for_creation || sessions.contains(&session)).then_some(socket))
}

pub(crate) fn prepare_shell(library: &Path, leaf_id: &str, automatic: bool) -> io::Result<PathBuf> {
    let uid = uzers::get_current_uid();
    creation_in(&socket_directory(uid)?, uid, library, leaf_id, automatic)
}

fn creation_in(
    root: &Path,
    uid: u32,
    library: &Path,
    leaf_id: &str,
    automatic: bool,
) -> io::Result<PathBuf> {
    ordinary_session(leaf_id).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Invalid saved shell identity")
    })?;
    require_absolute(library)?;
    ensure_socket_directory(root, uid)?;
    let key = binding::bind(
        root,
        library,
        binding::Use::Create {
            automatic,
            leaf: leaf_id,
        },
    )?
    .expect("creation selects a server");
    let name = format!("{key}-terminals.sock");
    let existing = existing_socket_in(root, uid, &name)?;
    Ok(select_socket(existing, leaf_id, true)?.unwrap_or_else(|| root.join(name)))
}

fn ensure_socket_directory(directory: &Path, uid: u32) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if private_socket_directory(directory, uid)? {
        Ok(())
    } else {
        Err(io::Error::other("Missing shell socket directory"))
    }
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn private_socket_directory(directory: &Path, uid: u32) -> io::Result<bool> {
    let metadata = match directory.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if missing(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "shell socket directory must be a real private directory owned by the current user",
        ));
    }
    Ok(true)
}

fn existing_socket_in(directory: &Path, uid: u32, name: &str) -> io::Result<Option<PathBuf>> {
    if !private_socket_directory(directory, uid)? {
        return Ok(None);
    }
    let socket = directory.join(name);
    let socket = match socket.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => {
            let target = match socket.canonicalize() {
                Ok(target) => target,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            };
            if target.parent() != Some(directory.canonicalize()?.as_path())
                || binding::socket_key(&target).is_none()
            {
                return Err(io::Error::other(
                    "Shell socket alias leaves the private shell namespace",
                ));
            }
            target
        }
        Ok(_) => socket,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let metadata = socket.symlink_metadata()?;
    if metadata.file_type().is_socket() && metadata.uid() == uid {
        Ok(Some(socket))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shell socket path is not an owned Unix socket",
        ))
    }
}

/// The ordinary shell session for one validated 12-character lowercase hex leaf
/// identity. Invalid identities return None; no tmux command is run.
pub fn ordinary_session(leaf_id: &str) -> Option<String> {
    (leaf_id.len() == 12
        && leaf_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then(|| format!("terminal-{leaf_id}"))
}

/// Refresh one leaf's saved cwd from its ordinary shell, even when that shell
/// is parked behind an external attachment. `socket` is the existing library
/// shell socket, never the attachment's server. Call this on a worker before
/// splitting so the new leaf can inherit the ordinary shell's current directory.
/// Only this in-memory field changes, and only after a successful read. No shell
/// is created, no client attaches, and nothing is persisted.
pub fn remember_shell_directory(
    leaf: &mut agent_interface_model::Leaf,
    socket: &Path,
) -> io::Result<()> {
    let session = ordinary_session(&leaf.id)
        .ok_or_else(|| io::Error::other("Working directory unavailable"))?;
    let directory = agent_interface_tmux::discovery::read_session_directory(socket, &session)?;
    leaf.cwd = Some(directory);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_test_support::short_temp_dir;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    #[test]
    fn tests_keep_out_of_the_persons_registry() {
        let uid = uzers::get_current_uid();
        let root = socket_directory(uid).unwrap();
        assert_ne!(root, PathBuf::from(format!("/tmp/agent-interface-{uid}")));
        let longest = root
            .join(format!("{}-terminals.sock", "0".repeat(32)))
            .as_os_str()
            .len();
        assert!(
            longest < SOCKET_PATH_LIMIT,
            "test socket path ({longest} bytes) must fit in {} bytes: {}",
            SOCKET_PATH_LIMIT - 1,
            root.display()
        );
    }

    #[test]
    fn the_registry_follows_tmux_tmpdir_and_refuses_an_unusable_one() {
        let default = PathBuf::from("/tmp/agent-interface-7");
        assert_eq!(registry_in(None, 7).unwrap(), default);
        assert_eq!(registry_in(Some("".into()), 7).unwrap(), default);
        assert_eq!(
            registry_in(Some("/private/run".into()), 7).unwrap(),
            PathBuf::from("/private/run/agent-interface-7")
        );
        let relative = registry_in(Some("run".into()), 7).unwrap_err();
        assert!(relative.to_string().contains("not an absolute folder"));
        // The longest accepted folder fills the path to the limit, NUL aside.
        let rest = "/agent-interface-7/".len() + 32 + "-terminals.sock".len();
        let fits = format!("/{}", "a".repeat(SOCKET_PATH_LIMIT - 1 - rest - 1));
        let socket = registry_in(Some(fits.clone().into()), 7)
            .unwrap()
            .join(format!("{}-terminals.sock", "0".repeat(32)));
        assert_eq!(socket.as_os_str().len(), SOCKET_PATH_LIMIT - 1);
        let long = registry_in(Some(format!("{fits}a").into()), 7).unwrap_err();
        assert!(long.to_string().contains("too long"));
    }

    #[test]
    fn the_server_is_selected_by_exact_session_ownership() {
        use agent_interface_test_support::TmuxServer;

        let server = TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        let cwd = server.address().0.canonicalize().unwrap();
        for (session, command) in [
            ("terminal-0123456789ab-extra", None),
            ("terminal-abcdef012345", Some(cwd.to_str().unwrap())),
        ] {
            let mut args = vec!["new-session", "-d", "-s", session];
            if let Some(cwd) = command {
                args.extend(["-c", cwd]);
            }
            args.push("sleep 60");
            server.run(&args).unwrap();
        }
        server
            .wait_for_pane_path("=terminal-abcdef012345:", &cwd)
            .unwrap();
        let select = |id, for_creation| select_socket(Some(socket.clone()), id, for_creation);
        assert_eq!(select("abcdef012345", false).unwrap(), Some(socket.clone()));
        let selected = select("abcdef012345", true).unwrap().unwrap();
        assert_eq!(selected, socket);
        let mut leaf = agent_interface_model::Leaf {
            id: "abcdef012345".into(),
            attachment: None,
            cwd: Some("/previous".into()),
            empty: false,
            view: None,
        };
        remember_shell_directory(&mut leaf, &selected).unwrap();
        assert_eq!(leaf.cwd.as_deref(), cwd.to_str());
        // A longer session name does not stand in for an ordinary shell.
        assert_eq!(select("0123456789ab", false).unwrap(), None);
        assert_eq!(select("0123456789ab", true).unwrap(), Some(socket.clone()));
        assert_eq!(select_socket(None, "0123456789ab", true).unwrap(), None);
        assert!(select("invalid", true).is_err());
        assert!(server.run(&["list-clients"]).unwrap().is_empty());
        let names = agent_interface_tmux::discovery::read_sessions(&socket).unwrap();
        assert!(!names.contains(&"terminal-0123456789ab".into()));
    }

    fn expose_private_server(
        root: &Path,
        key_socket: &Path,
        leaf: &str,
    ) -> agent_interface_test_support::TmuxServer {
        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                &ordinary_session(leaf).unwrap(),
                "sh",
            ])
            .unwrap();
        let socket = server.socket().unwrap();
        assert_eq!(key_socket.parent(), Some(root));
        std::fs::hard_link(&socket, key_socket).unwrap();
        server
    }

    fn ensure_fixture_session(socket: &Path, leaf: &str) {
        use agent_interface_tmux::shells::{Environment, Request, ensure};
        let environment = Environment::capture().unwrap().prepared(|cmd| {
            // Product ensure already specifies -S and clears the inherited environment.
            let private = PathBuf::from(
                cmd.get_args()
                    .skip_while(|arg| *arg != "-S")
                    .nth(1)
                    .unwrap(),
            )
            .parent()
            .unwrap()
            .to_owned();
            cmd.env("TMUX_TMPDIR", private);
        });
        ensure(
            socket,
            &[Request {
                id: leaf.into(),
                cwd: None,
            }],
            &environment,
        )
        .unwrap();
    }

    fn create_saved_shell(library: &Path) -> String {
        use agent_interface_store::Store;
        Store::open_or_create(library).unwrap();
        let mut store = Store::open_existing_writable(library).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(None, "/tmp".into(), false);
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        model.tab().unwrap().focus.clone()
    }

    #[test]
    fn moved_library_reuses_its_running_shell_and_copy_gets_a_separate_server() {
        use agent_interface_tmux::discovery::read_attachment_policy;
        use std::fs;
        let base = tempfile::Builder::new()
            .tempdir_in(short_temp_dir())
            .unwrap();
        let original = base.path().join("original");
        let root = base.path().join("sockets");
        fs::create_dir(&original).unwrap();
        let saved = create_saved_shell(&original);
        let uid = uzers::get_current_uid();
        ensure_socket_directory(&root, uid).unwrap();
        let leaf = saved.as_str();
        let session = ordinary_session(leaf).unwrap();
        // Seed a 16-hex owner entry as 0.5.9 recorded in library-shell-owners.json.
        let key16 = "0123456789abcdef";
        binding::seed_registered_owner(&root, key16, &original).unwrap();
        let registered = root.join(format!("{key16}-terminals.sock"));
        let server = expose_private_server(&root, &registered, leaf);
        let before = read_attachment_policy(&registered, &session).unwrap();
        assert_eq!(
            lookup_in(&root, uid, &original).unwrap(),
            Some(registered.clone())
        );
        assert_eq!(
            creation_in(&root, uid, &original, leaf, true).unwrap(),
            registered
        );
        assert_eq!(
            binding::bind(&root, &original, binding::Use::Open).unwrap(),
            Some(key16.to_owned())
        );

        let moved = base.path().join(if cfg!(target_os = "linux") {
            OsStr::from_bytes(b"moved-\xff")
        } else {
            OsStr::new("moved")
        });
        fs::rename(&original, &moved).unwrap();
        let copy = base.path().join("copy");
        fs::create_dir(&copy).unwrap();
        for file in ["layouts.db", ".shell-server.json"] {
            fs::copy(moved.join(file), copy.join(file)).unwrap();
        }
        assert!(lookup_in(&root, uid, &copy).unwrap().is_none());
        let copy_socket = creation_in(&root, uid, &copy, leaf, true).unwrap();
        assert_ne!(copy_socket, registered);
        let second = expose_private_server(&root, &copy_socket, leaf);
        ensure_fixture_session(&copy_socket, leaf);
        assert_ne!(
            read_attachment_policy(&copy_socket, &session)
                .unwrap()
                .server_pid,
            before.server_pid
        );
        // Simulate losing the marker after committing the private registry.
        fs::remove_file(moved.join(".shell-server.json")).unwrap();
        let found = select_socket(lookup_in(&root, uid, &moved).unwrap(), leaf, false)
            .unwrap()
            .unwrap();
        assert_eq!(found, registered);
        assert_eq!(
            creation_in(&root, uid, &moved, leaf, true).unwrap(),
            registered
        );
        ensure_fixture_session(&found, leaf);
        assert_eq!(read_attachment_policy(&found, &session).unwrap(), before);
        for server in [&server, &second] {
            assert_eq!(
                server
                    .run(&["list-sessions", "-F", "#{session_name}"])
                    .unwrap()
                    .lines()
                    .count(),
                2
            );
            assert!(server.run(&["list-clients"]).unwrap().is_empty());
        }
    }

    #[test]
    fn recovery_reconnects_registered_owners_and_ignores_unregistered_sockets() {
        use std::fs;
        let base = tempfile::Builder::new()
            .prefix("ai-s-")
            .tempdir_in(short_temp_dir())
            .unwrap();
        let root = base.path().join("s");
        let uid = uzers::get_current_uid();
        ensure_socket_directory(&root, uid).unwrap();

        // Registered 16-hex owner moved across paths/volumes (new inodes, original removed).
        let former16 = base.path().join("f16");
        fs::create_dir(&former16).unwrap();
        let leaf16 = create_saved_shell(&former16);
        let key16 = "0123456789abcdef";
        binding::seed_registered_owner(&root, key16, &former16).unwrap();
        let sock16 = root.join(format!("{key16}-terminals.sock"));
        let _server16 = expose_private_server(&root, &sock16, &leaf16);

        let dest16 = base.path().join("d16");
        fs::create_dir(&dest16).unwrap();
        fs::copy(former16.join("layouts.db"), dest16.join("layouts.db")).unwrap();
        fs::remove_dir_all(&former16).unwrap();
        assert!(lookup_in(&root, uid, &dest16).unwrap().is_none());
        let automatic_err = creation_in(&root, uid, &dest16, &leaf16, true).unwrap_err();
        assert!(automatic_err.to_string().contains(binding::RECOVERY));
        assert_eq!(
            binding::bind(&root, &dest16, binding::Use::Recover(&former16)).unwrap(),
            Some(key16.to_owned())
        );
        assert_eq!(lookup_in(&root, uid, &dest16).unwrap(), Some(sock16));

        // Registered 32-hex owner moved across paths/volumes (new inodes, original removed).
        let former32 = base.path().join("f32");
        fs::create_dir(&former32).unwrap();
        let leaf32 = create_saved_shell(&former32);
        let sock32 = creation_in(&root, uid, &former32, &leaf32, false).unwrap();
        let key32 = binding::socket_key(&sock32)
            .expect("32-hex socket key")
            .to_owned();
        assert_eq!(key32.len(), 32);
        let _server32 = expose_private_server(&root, &sock32, &leaf32);

        let dest32 = base.path().join("d32");
        fs::create_dir(&dest32).unwrap();
        for file in ["layouts.db", ".shell-server.json"] {
            fs::copy(former32.join(file), dest32.join(file)).unwrap();
        }
        fs::remove_dir_all(&former32).unwrap();
        assert_eq!(
            binding::bind(&root, &dest32, binding::Use::Recover(&former32)).unwrap(),
            Some(key32)
        );
        assert_eq!(lookup_in(&root, uid, &dest32).unwrap(), Some(sock32));

        // An unregistered path-hashed 16-hex socket is never adopted by lookup, Open, or Recover.
        use sha2::{Digest, Sha256};
        let unreg_former = base.path().join("uf");
        fs::create_dir(&unreg_former).unwrap();
        let leaf_unreg = create_saved_shell(&unreg_former);
        let legacy_hash = format!("{:x}", Sha256::digest(unreg_former.as_os_str().as_bytes()));
        let unreg_sock = root.join(format!("{}-terminals.sock", &legacy_hash[..16]));
        let _server_unreg = expose_private_server(&root, &unreg_sock, &leaf_unreg);
        assert!(lookup_in(&root, uid, &unreg_former).unwrap().is_none());
        assert!(
            binding::bind(&root, &unreg_former, binding::Use::Open)
                .unwrap()
                .is_none()
        );
        let unreg_dest = base.path().join("ud");
        fs::create_dir(&unreg_dest).unwrap();
        fs::copy(
            unreg_former.join("layouts.db"),
            unreg_dest.join("layouts.db"),
        )
        .unwrap();
        fs::remove_dir_all(&unreg_former).unwrap();
        assert!(binding::bind(&root, &unreg_dest, binding::Use::Recover(&unreg_former)).is_err());
        let fresh = creation_in(&root, uid, &unreg_dest, &leaf_unreg, true).unwrap();
        assert_ne!(fresh, unreg_sock);
    }

    #[test]
    fn relative_library_path_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let uid = uzers::get_current_uid();
        let relative = Path::new("relative/library");
        assert_eq!(
            lookup_in(root.path(), uid, relative).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            creation_in(root.path(), uid, relative, "0123456789ab", false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn failed_discovery_does_not_authorize_creation() {
        // A socket in a private folder that accepts connections but never
        // answers, so its sessions cannot be read. The folder is a short one so
        // the path stays within macOS's Unix socket limit.
        let root = tempfile::Builder::new()
            .prefix("ai-s-")
            .tempdir_in(short_temp_dir())
            .unwrap();
        let unresponsive = root.path().join("unresponsive.sock");
        let _listener = UnixListener::bind(&unresponsive).unwrap();
        assert!(select_socket(Some(unresponsive), "0123456789ab", true).is_err());
    }

    #[test]
    fn a_socket_alias_must_stay_in_the_folder_and_lead_to_a_socket() {
        // Short private fixture paths stay within macOS's Unix socket limit.
        let fixture = tempfile::Builder::new()
            .prefix("ai-s-")
            .tempdir_in(short_temp_dir())
            .unwrap();
        let private = |name: &str| {
            let directory = fixture.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
            directory
        };
        let (directory, outside) = (private("s"), private("o"));
        let uid = uzers::get_current_uid();
        let name = "0123456789abcdef-terminals.sock";
        let socket = directory.join(name);
        let _listener = UnixListener::bind(&socket).unwrap();
        assert_eq!(
            existing_socket_in(&directory, uid, name).unwrap(),
            Some(socket)
        );
        // A link to a validly named socket in another private folder.
        let _elsewhere = UnixListener::bind(outside.join(name)).unwrap();
        let alias = "fedcba9876543210-terminals.sock";
        std::os::unix::fs::symlink(outside.join(name), directory.join(alias)).unwrap();
        assert!(existing_socket_in(&directory, uid, alias).is_err());
        // A file under a socket's name is refused and left as it is.
        let file = "0123456789abcdef0123456789abcdef-terminals.sock";
        std::fs::write(directory.join(file), b"preserve").unwrap();
        assert_eq!(
            existing_socket_in(&directory, uid, file)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(std::fs::read(directory.join(file)).unwrap(), b"preserve");
    }

    #[test]
    fn explicit_creation_makes_only_a_private_parent_and_rejects_unsafe_reuse() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("shells");
        ensure_socket_directory(&parent, uzers::get_current_uid()).unwrap();
        assert_eq!(parent.read_dir().unwrap().count(), 0);
        assert_eq!(parent.symlink_metadata().unwrap().mode() & 0o777, 0o700);
        ensure_socket_directory(&parent, uzers::get_current_uid()).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            ensure_socket_directory(&parent, uzers::get_current_uid())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(parent.symlink_metadata().unwrap().mode() & 0o777, 0o755);
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&parent, &link).unwrap();
        assert_eq!(
            ensure_socket_directory(&link, uzers::get_current_uid())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
