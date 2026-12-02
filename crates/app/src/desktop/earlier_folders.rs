//! First-start adoption of a library left by tmux-workspaces.
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

use super::settings;
use crate::library::location::former_library;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

const PENDING: &str = ".agent-interface-pending-folder-move";
const ACCEPTANCE: &str = "earlier-folder-acceptance.json";
type Identity = (u64, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Move,
    InPlace,
    NotNow,
    FreshSettings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Folders {
    // Unix paths need not be UTF-8. A restarted app may have a different environment.
    source: Vec<u8>,
    destination: Vec<u8>,
    id: String,
    custom: bool,
    library: Identity,
    config: Option<Identity>,
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    terms: (String, String),
    #[serde(skip_serializing_if = "Option::is_none")]
    library: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    move_id: Option<String>,
}

#[derive(Clone)]
pub(super) struct Offer {
    pub earlier: PathBuf,
    pub destination: PathBuf,
    earlier_config: PathBuf,
    config: PathBuf,
    folders: Folders,
    pub resuming: bool,
}

fn entry(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn directory_id(path: &Path) -> io::Result<Option<Identity>> {
    Ok(entry(path)?
        .filter(fs::Metadata::is_dir)
        .map(|m| (m.dev(), m.ino())))
}

fn read_record<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular folder-choice record"));
    }
    let mut bytes = Vec::new();
    file.take(32 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 {
        return Err(io::Error::other("Folder-choice record is too large"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn publish(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

fn move_folder(source: &Path, destination: &Path) -> io::Result<()> {
    renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE).map_err(|error| {
        io::Error::other(format!(
            "Could not move {} to {}: {error}",
            source.display(),
            destination.display()
        ))
    })
}

/// Moved preferences can contain unknown settings. Keep their original bytes
/// and use the same version check as the normal acceptance in settings.toml.
pub(super) fn acceptance(settings: &Path) -> Option<(String, String)> {
    read_record::<Receipt>(&settings.with_file_name(ACCEPTANCE))
        .ok()
        .map(|receipt| receipt.terms)
}

/// The person's saved implicit library. A disconnected drive stays disconnected
/// rather than being initialized with an empty library on its next access.
pub(crate) fn in_place_library(settings: &Path) -> io::Result<Option<PathBuf>> {
    let receipt: Receipt = match read_record(&settings.with_file_name(ACCEPTANCE)) {
        Ok(receipt) => receipt,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(bytes) = receipt.library else {
        return Ok(None);
    };
    let path = Path::new(OsStr::from_bytes(&bytes));
    if !path.is_absolute() || !path.join("layouts.db").is_file() {
        return Err(io::Error::other(format!(
            "The earlier library at {} is unavailable",
            path.display()
        )));
    }
    path.canonicalize().map(Some)
}

impl Offer {
    pub fn at_launch(explicit: Option<&Path>) -> io::Result<Option<Self>> {
        Self::launch_from(
            explicit,
            std::env::var_os("AGENT_INTERFACE_DATA_DIR"),
            settings::path(),
            std::env::var_os("XDG_DATA_HOME"),
            std::env::var_os("TMUX_WORKSPACES_DATA_DIR"),
        )
    }

    fn launch_from(
        explicit: Option<&Path>,
        selected: Option<OsString>,
        settings: Option<PathBuf>,
        data_home: Option<OsString>,
        custom: Option<OsString>,
    ) -> io::Result<Option<Self>> {
        if explicit.is_some() || selected.is_some_and(|s| !s.is_empty()) {
            return Ok(None);
        }
        let Some(settings) = settings else {
            return Ok(None);
        };
        let root = data_home
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("~/.local/share"));
        let custom = custom.filter(|s| !s.is_empty());
        let old = custom
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("tmux-workspaces"));
        Self::detect(
            root.join("agent-interface"),
            settings.parent().unwrap().to_owned(),
            &old,
            custom.is_some(),
        )
    }

    fn detect(
        destination: PathBuf,
        config: PathBuf,
        old: &Path,
        custom: bool,
    ) -> io::Result<Option<Self>> {
        let pending = config.with_file_name(PENDING);
        let fresh = match entry(&pending) {
            Ok(Some(_)) => {
                // A pending move is never silently treated as a fresh install.
                return Self::inspect(&destination, &config, old, custom, true).map_err(|error|
                    io::Error::other(format!("{error}. Quit and restore the original folders to retry. To cancel the remaining move, move {} aside while the app is closed, then reopen it.", pending.display())));
            }
            Ok(None) => Self::inspect(&destination, &config, old, custom, false),
            Err(error) => Err(error),
        };
        Ok(fresh.unwrap_or_else(|error| {
            eprintln!("Agent Interface could not check for earlier folders: {error}");
            None
        }))
    }

    fn inspect(
        destination: &Path,
        config: &Path,
        old: &Path,
        custom: bool,
        resuming: bool,
    ) -> io::Result<Option<Self>> {
        let destination = former_library(destination)?;
        let config = former_library(config)?;
        if !resuming && (entry(&destination)?.is_some() || entry(&config)?.is_some()) {
            return Ok(None);
        }
        let earlier_config = config.with_file_name("tmux-workspaces");
        let folders = if resuming {
            let record: Folders = read_record(&config.with_file_name(PENDING))?;
            if destination.as_os_str().as_bytes() != record.destination {
                return Err(io::Error::other(format!(
                    "The pending move uses the data folder {}",
                    Path::new(OsStr::from_bytes(&record.destination)).display()
                )));
            }
            record
        } else {
            let earlier = former_library(old)?;
            if !entry(&earlier.join("layouts.db"))?.is_some_and(|m| m.is_file()) {
                return Ok(None);
            }
            let library = fs::metadata(&earlier)?;
            Folders {
                source: earlier.as_os_str().as_bytes().to_owned(),
                destination: destination.as_os_str().as_bytes().to_owned(),
                custom,
                id: uuid::Uuid::new_v4().to_string(),
                library: (library.dev(), library.ino()),
                config: directory_id(&earlier_config)?,
            }
        };
        Ok(Some(Self {
            earlier: PathBuf::from(OsStr::from_bytes(&folders.source)),
            destination,
            earlier_config,
            config,
            folders,
            resuming,
        }))
    }

    fn check_source(&self) -> io::Result<()> {
        if directory_id(&self.earlier)? != Some(self.folders.library) {
            return Err(io::Error::other(
                "The earlier folder changed or is a symbolic link",
            ));
        }
        let shared = self.earlier == self.earlier_config && self.destination == self.config;
        if self.destination.starts_with(&self.earlier)
            || self.config.starts_with(&self.earlier)
            || (!shared
                && (self.earlier == self.earlier_config
                    || self.destination == self.config
                    || self.earlier.starts_with(&self.earlier_config)
                    || self.earlier_config.starts_with(&self.earlier)
                    || self.config.starts_with(&self.destination)
                    || self.destination.starts_with(&self.config)
                    || self.destination.starts_with(&self.earlier_config)))
        {
            return Err(io::Error::other("The library and settings paths overlap"));
        }
        if self.folders.custom {
            for file in fs::read_dir(&self.earlier)? {
                let file = file?;
                let name = file.file_name();
                if name == ".DS_Store" && file.file_type()?.is_file() {
                    continue;
                }
                if !matches!(
                    name.to_str(),
                    Some(
                        "layouts.db"
                            | "layouts.db-wal"
                            | "layouts.db-shm"
                            | "layouts.db-journal"
                            | ".shell-server.json"
                            | "artifacts"
                            | "profile-operations"
                    )
                ) {
                    return Err(io::Error::other(format!(
                        "The library folder also contains {:?}",
                        name
                    )));
                }
            }
        }
        if let Some(parent) = self
            .destination
            .parent()
            .and_then(|p| p.ancestors().find(|p| p.is_dir()))
            && parent.metadata()?.dev() != self.folders.library.0
        {
            return Err(io::Error::other("The library is on a different filesystem"));
        }
        if entry(&self.earlier_config)?.is_some() && self.folders.config.is_none() {
            return Err(io::Error::other(
                "Move requires a settings directory. Symbolic links and other file types stay in place",
            ));
        }
        if self.folders.config.is_some() && entry(&self.earlier_config.join(ACCEPTANCE))?.is_some()
        {
            return Err(io::Error::other(
                "The earlier settings folder already contains a folder-choice file",
            ));
        }
        Ok(())
    }

    pub fn settings_move(&self) -> Option<(&Path, &Path)> {
        self.folders
            .config
            .filter(|_| self.earlier != self.earlier_config)
            .map(|_| (self.earlier_config.as_path(), self.config.as_path()))
    }

    pub fn recovery_status(&self) -> String {
        let mut status =
            if directory_id(&self.destination).ok().flatten() == Some(self.folders.library) {
                format!("Your library has moved to {}.", self.destination.display())
            } else {
                format!(
                    "The recorded library is absent from {}. Its earlier path was {}.",
                    self.destination.display(),
                    self.earlier.display()
                )
            };
        if let Some(id) = self.folders.config
            && self.config != self.destination
        {
            if directory_id(&self.config).ok().flatten() == Some(id) {
                status.push_str(&format!(
                    " Your settings have moved to {}.",
                    self.config.display()
                ));
            } else {
                status.push_str(&format!(
                    " The earlier settings path is {}.",
                    self.earlier_config.display()
                ));
            }
        }
        status
    }

    pub fn can_use_fresh_settings(&self) -> bool {
        self.resuming
            && directory_id(&self.destination).ok().flatten() == Some(self.folders.library)
            && entry(&self.destination.join("layouts.db"))
                .ok()
                .flatten()
                .is_some_and(|m| m.is_file())
            && matches!(entry(&self.config), Ok(None))
    }

    /// Stop only this unfinished move. Neither source nor destination changes.
    pub fn cancel(&self) -> io::Result<()> {
        self.with_lock(|| {
            let pending = self.config.with_file_name(PENDING);
            if !self.resuming || read_record::<Folders>(&pending)? != self.folders {
                return Err(io::Error::other(
                    "The pending move changed. Reopen the app to check it",
                ));
            }
            fs::remove_file(pending)
        })
    }

    pub fn move_problem(&self) -> io::Result<()> {
        if self.resuming && directory_id(&self.destination)? == Some(self.folders.library) {
            return Ok(());
        }
        self.check_source()
    }

    pub fn apply(&self, choice: Choice, terms: &(String, String)) -> io::Result<()> {
        self.apply_with(choice, terms, crate::library::remember_server).map_err(|error| {
            if choice == Choice::Move && directory_id(&self.destination).ok().flatten() == Some(self.folders.library) {
                io::Error::other(format!("Your library is now in {}. Check the settings folders {} and {}, then reopen the app for recovery choices. {error}",
                    self.destination.display(), self.earlier_config.display(), self.config.display()))
            } else { error }
        })
    }

    fn apply_with(
        &self,
        choice: Choice,
        terms: &(String, String),
        remember: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.with_lock(|| self.apply_locked(choice, terms, remember))
    }

    fn with_lock(&self, action: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let parent = self.config.parent().unwrap();
        fs::create_dir_all(parent)?;
        // Serialize the choices of two first-start windows, including after a
        // crash. Unlock explicitly because a concurrent fork can briefly
        // inherit the descriptor before exec.
        let lock = fs::File::open(parent)?;
        lock.try_lock().map_err(io::Error::other)?;
        let result = action();
        lock.unlock()?;
        result
    }

    fn apply_locked(
        &self,
        choice: Choice,
        terms: &(String, String),
        remember: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let pending = self.config.with_file_name(PENDING);
        let underway = entry(&pending)?.is_some();
        if underway {
            if !matches!(choice, Choice::Move | Choice::FreshSettings)
                || read_record::<Folders>(&pending)? != self.folders
            {
                return Err(io::Error::other(
                    "Another folder move is pending. Reopen the app to continue it",
                ));
            }
        } else if self.resuming
            || choice == Choice::FreshSettings
            || entry(&self.config)?.is_some()
            || entry(&self.destination)?.is_some()
        {
            return Err(io::Error::other(
                "The destination changed. Reopen the app to use its current folders",
            ));
        }
        let receipt = Receipt {
            terms: terms.clone(),
            move_id: matches!(choice, Choice::Move | Choice::FreshSettings)
                .then(|| self.folders.id.clone()),
            library: None,
        };
        if choice == Choice::FreshSettings {
            if !self.can_use_fresh_settings() {
                return Err(io::Error::other(
                    "The moved library or settings destination changed. Reopen the app to check it",
                ));
            }
            self.new_config(&receipt)?;
            return fs::remove_file(pending);
        }
        if choice != Choice::Move {
            if choice == Choice::InPlace
                && (fs::metadata(&self.earlier).map(|m| (m.dev(), m.ino()))?
                    != self.folders.library
                    || !entry(&self.earlier.join("layouts.db"))?.is_some_and(|m| m.is_file()))
            {
                return Err(io::Error::other(
                    "The earlier library changed. Reopen the app to choose again",
                ));
            }
            let library = if choice == Choice::InPlace {
                Some(
                    self.earlier
                        .canonicalize()?
                        .as_os_str()
                        .as_bytes()
                        .to_owned(),
                )
            } else {
                None
            };
            return self.new_config(&Receipt { library, ..receipt });
        }

        let already_moved =
            underway && directory_id(&self.destination)? == Some(self.folders.library);
        if already_moved
            && directory_id(&self.config)?.is_some()
            && read_record::<Receipt>(&self.config.join(ACCEPTANCE))
                .is_ok_and(|saved| saved.move_id == receipt.move_id)
        {
            // Acceptance was published before a crash (including fresh settings).
            return fs::remove_file(pending);
        }
        if !already_moved {
            self.check_source()?;
        }
        if !underway {
            fs::create_dir_all(self.destination.parent().unwrap())?;
            publish(&pending, &self.folders)?;
        }
        if !already_moved {
            let relocate = || {
                if directory_id(&self.earlier)? != Some(self.folders.library) {
                    return Err(io::Error::other("The earlier library changed"));
                }
                remember(&self.earlier)?;
                move_folder(&self.earlier, &self.destination)
            };
            if let Err(error) = relocate() {
                fs::remove_file(&pending)?;
                return Err(error);
            }
        }
        // The first rename may already have succeeded on a previous run.
        // Complete only the recorded directories. Each rename refuses even
        // an empty directory or dangling symlink that appeared since the offer.
        if let Some(id) = self.folders.config {
            if directory_id(&self.config)? != Some(id) {
                if directory_id(&self.earlier_config)? != Some(id) {
                    return Err(io::Error::other(
                        "The earlier settings folder changed; the library has already moved",
                    ));
                }
                move_folder(&self.earlier_config, &self.config)?;
            }
            if entry(&self.config.join(ACCEPTANCE))?.is_none() {
                publish(&self.config.join(ACCEPTANCE), &receipt)?;
            }
        } else if entry(&self.config)?.is_none() {
            self.new_config(&receipt)?;
        }
        // Only our own completed save can finish a retry. A foreign destination
        // with the same terms version must remain untouched.
        if directory_id(&self.config)?.is_none()
            || read_record::<Receipt>(&self.config.join(ACCEPTANCE))?.move_id != receipt.move_id
        {
            return Err(io::Error::other(
                "Another settings folder occupies the destination",
            ));
        }
        fs::remove_file(pending)
    }

    fn new_config(&self, receipt: &Receipt) -> io::Result<()> {
        let staged = tempfile::tempdir_in(self.config.parent().unwrap())?;
        publish(&staged.path().join(ACCEPTANCE), receipt)?;
        move_folder(staged.path(), &self.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn offer(root: &Path) -> Option<Offer> {
        Offer::detect(
            root.join("data/agent-interface"),
            root.join("config/agent-interface"),
            &root.join("saved workspaces"),
            true,
        )
        .unwrap()
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("saved workspaces");
        fs::create_dir(&library).unwrap();
        fs::write(library.join("layouts.db"), b"original library").unwrap();
        root
    }

    fn terms() -> (String, String) {
        (
            super::super::terms::VERSION.into(),
            "2026-12-01T12:00:00Z".into(),
        )
    }

    #[test]
    fn move_preserves_settings_and_sidecars_and_resumes_after_a_conflict() {
        let root = fixture();
        let config = root.path().join("config/tmux-workspaces");
        fs::create_dir_all(config.join("themes")).unwrap();
        fs::write(
            config.join("settings.toml"),
            b"theme = 'light'\n# keep this\n",
        )
        .unwrap();
        let first = offer(root.path()).unwrap();
        fs::write(first.earlier.join("layouts.db-wal"), b"journal").unwrap();
        fs::write(first.earlier.join(".DS_Store"), b"finder").unwrap();
        // A second process occupies the settings destination after preflight.
        assert!(
            first
                .apply_with(Choice::Move, &terms(), |old| {
                    assert_eq!(old, first.earlier);
                    fs::create_dir(&first.config)?;
                    fs::write(first.config.join("other"), b"untouched")
                })
                .is_err()
        );
        assert_eq!(fs::read(first.config.join("other")).unwrap(), b"untouched");
        assert_eq!(
            fs::read(first.destination.join("layouts.db-wal")).unwrap(),
            b"journal"
        );
        assert!(config.join("settings.toml").is_file());
        fs::rename(&first.config, root.path().join("other settings")).unwrap();
        let retry = offer(root.path()).unwrap();
        assert!(retry.resuming);
        retry
            .apply_with(Choice::Move, &terms(), |_| panic!("already moved"))
            .unwrap();
        assert_eq!(
            fs::read(first.config.join("settings.toml")).unwrap(),
            b"theme = 'light'\n# keep this\n"
        );
        assert!(first.config.join("themes").is_dir());
        let loaded = settings::load_preferences(&first.config.join("settings.toml"));
        assert_eq!(loaded.theme, "light");
        assert_eq!(loaded.terms, Some(terms()));
        assert_eq!(
            acceptance(&first.config.join("settings.toml")),
            Some(terms())
        );
        assert!(offer(root.path()).is_none());
    }

    #[test]
    fn in_place_and_not_now_remember_the_choice_without_moving_mixed_content() {
        for choice in [Choice::InPlace, Choice::NotNow] {
            let root = fixture();
            let first = offer(root.path()).unwrap();
            fs::write(first.earlier.join("unrelated"), b"keep").unwrap();
            assert!(first.move_problem().is_err());
            first
                .apply_with(choice, &terms(), |_| panic!("should not bind shells"))
                .unwrap();
            assert!(offer(root.path()).is_none());
            let settings = first.config.join("settings.toml");
            assert_eq!(
                in_place_library(&settings).unwrap(),
                (choice == Choice::InPlace).then(|| first.earlier.canonicalize().unwrap())
            );
            assert_eq!(acceptance(&settings), Some(terms()));
            assert_eq!(fs::read(first.earlier.join("unrelated")).unwrap(), b"keep");
            fs::remove_file(first.earlier.join("layouts.db")).unwrap();
            if choice == Choice::InPlace {
                assert!(in_place_library(&settings).is_err());
            }
        }
    }

    #[test]
    fn cancel_before_the_rename_discards_only_the_recorded_move() {
        let root = fixture();
        let first = offer(root.path()).unwrap();
        fs::create_dir_all(first.config.parent().unwrap()).unwrap();
        let pending = first.config.with_file_name(PENDING);
        publish(&pending, &first.folders).unwrap();
        let resumed = offer(root.path()).unwrap();
        fs::rename(&first.earlier, root.path().join("original")).unwrap();
        assert!(resumed.move_problem().is_err());
        assert!(!resumed.can_use_fresh_settings());
        let mut stale = resumed.clone();
        stale.folders.id.push('x');
        assert!(stale.cancel().is_err());
        assert!(pending.is_file());
        resumed.cancel().unwrap();
        assert!(offer(root.path()).is_none());
        assert!(root.path().join("original/layouts.db").is_file());
        assert!(!first.destination.exists() && !first.config.exists());
    }

    #[test]
    fn after_the_library_moves_only_vacant_settings_can_be_initialized() {
        for conflict in [false, true] {
            let root = fixture();
            let config = root.path().join("config/tmux-workspaces");
            fs::create_dir_all(&config).unwrap();
            let first = offer(root.path()).unwrap();
            // Change the settings source between the library and settings steps.
            assert!(
                first
                    .apply_with(Choice::Move, &terms(), |_| fs::rename(
                        &config,
                        root.path().join("saved config")
                    ))
                    .is_err()
            );
            let retry = offer(root.path()).unwrap();
            assert!(retry.can_use_fresh_settings());
            if conflict {
                symlink("missing", &retry.config).unwrap();
                assert!(
                    retry
                        .apply_with(Choice::FreshSettings, &terms(), |_| unreachable!())
                        .is_err()
                );
                assert!(retry.config.is_symlink());
                retry.cancel().unwrap();
                assert!(retry.config.is_symlink());
            } else {
                retry
                    .apply_with(Choice::FreshSettings, &terms(), |_| unreachable!())
                    .unwrap();
                assert_eq!(
                    settings::load_preferences(&retry.config.join("settings.toml")).terms,
                    Some(terms())
                );
            }
            assert_eq!(
                fs::read(retry.destination.join("layouts.db")).unwrap(),
                b"original library"
            );
            assert!(root.path().join("saved config").is_dir());
            assert!(!retry.config.with_file_name(PENDING).exists());
        }
    }

    #[test]
    fn startup_overrides_and_shared_xdg_folders() {
        let root = fixture();
        let earlier = root.path().join("tmux-workspaces");
        fs::create_dir(&earlier).unwrap();
        fs::write(earlier.join("layouts.db"), b"shared").unwrap();
        fs::write(earlier.join("settings.toml"), b"theme = 'light'").unwrap();
        let settings = root.path().join("agent-interface/settings.toml");
        let probe = |explicit: Option<&Path>, selected: Option<&str>, custom: Option<&Path>| {
            Offer::launch_from(
                explicit,
                selected.map(Into::into),
                Some(settings.clone()),
                Some(root.path().into()),
                custom.map(Into::into),
            )
        };
        assert!(probe(Some(root.path()), None, None).unwrap().is_none());
        assert!(probe(None, Some("chosen"), None).unwrap().is_none());
        assert_eq!(
            probe(None, None, Some(&root.path().join("saved workspaces")))
                .unwrap()
                .unwrap()
                .earlier,
            root.path().join("saved workspaces").canonicalize().unwrap()
        );
        // A stale optional override with a non-directory ancestor does not prevent startup.
        assert!(
            probe(None, None, Some(&earlier.join("layouts.db/child")))
                .unwrap()
                .is_none()
        );
        let shared = probe(None, Some(""), Some(Path::new(""))).unwrap().unwrap();
        shared
            .apply_with(Choice::Move, &terms(), |_| Ok(()))
            .unwrap();
        assert_eq!(
            fs::read(settings.with_file_name("layouts.db")).unwrap(),
            b"shared"
        );
        assert_eq!(settings::load_preferences(&settings).theme, "light");
        assert!(probe(None, None, None).unwrap().is_none());
        let pending = root.path().join(PENDING);
        fs::write(&pending, b"damaged").unwrap();
        let problem = probe(None, None, None).err().unwrap().to_string();
        assert!(problem.contains(PENDING) && problem.contains("move"));
        assert_eq!(fs::read(&pending).unwrap(), b"damaged");
    }

    #[test]
    fn only_an_earlier_database_and_two_vacant_destinations_offer_a_choice() {
        let root = fixture();
        let first = offer(root.path()).unwrap();
        assert!(!first.config.exists() && !first.destination.exists());
        fs::create_dir_all(first.destination.parent().unwrap()).unwrap();
        symlink("missing", &first.destination).unwrap();
        assert!(offer(root.path()).is_none());
        assert!(
            first
                .apply_with(Choice::Move, &terms(), |_| Ok(()))
                .is_err()
        );
        assert!(first.destination.is_symlink());
        fs::remove_file(&first.destination).unwrap();
        fs::create_dir_all(&first.config).unwrap();
        assert!(offer(root.path()).is_none());
        fs::remove_dir(&first.config).unwrap();
        fs::create_dir_all(&first.earlier_config).unwrap();
        fs::remove_file(first.earlier.join("layouts.db")).unwrap();
        assert!(offer(root.path()).is_none());
    }
}
