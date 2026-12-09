//! The commands `install.sh` runs, through the app binary, to install Agent
//! Backbone from its signed release.
//!
//! The installer downloads every file with curl; these commands make every
//! check, through the vendored `backbone-release` crate, and hold no state
//! between runs:
//!
//! 1. `check` says whether Backbone may be installed at all: the build has
//!    a release key, and no earlier Backbone is in the way.
//! 2. `verify-manifest` verifies the downloaded manifest and its signature
//!    against the release key and the installed version, and prints the
//!    release's version and this target's archive name. Given the archive
//!    too, it also checks the archive's digest, that it unpacks, and that its
//!    program runs and reports the release. It allows an earlier
//!    Backbone still in place, so the installer can verify the release
//!    before it removes that one.
//! 3. `install` verifies the manifest again, checks the archive's digest
//!    and puts Backbone in place by renames. On Linux it unpacks `backbone`
//!    into `~/.local/bin`. On macOS it unpacks `Agent Backbone.app` into
//!    `~/Applications`, and makes `~/.local/bin/backbone` a symbolic link to
//!    the program: the one inside the bundle in releases up to 0.2.1-rc.1,
//!    and from 0.2.1 the archive's own `backbone`, which goes in `bin` under
//!    Backbone's folder, beside a bundle that only launches it. On both, it
//!    puts the archive's `LICENSE` and `THIRD-PARTY-NOTICES` in
//!    `agent-backbone` under `XDG_DATA_HOME` when that is an absolute path,
//!    else under `~/.local/share`.
//!
//! The target decides the layout: a target ending in `-apple-darwin` has
//! the bundle, and its archive says where the program goes. The installer
//! owns Backbone while a marker it writes beside `~/.local/bin/backbone`
//! exists and names that layout, also once `backbone upgrade` has replaced
//! the program or the bundle. Only an owned program is run, with
//! `--version`, to learn the installed version. Each refusal has its own
//! exit status, listed in [`status`].

use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

use backbone_release::{Refusal, TrustedKey, VerifiedManifest};
use semver::Version;

/// The release key's public half, the base64 line of its minisign `.pub`
/// file (key ID 7BE270324422E708), or `None` for a build that trusts no
/// release and installs no Backbone.
const RELEASE_KEY: Option<&str> = Some("RWQI5yJEMnDieyjjynCH+HnNmcBujqcE05G39/vwSN8l6UvVFkEBR5UU");

/// The exit statuses the installer tells apart.
pub mod status {
    /// Backbone could not be installed, for a reason of this computer.
    pub const FAILED: u8 = 1;
    /// The command was not given as [`USAGE`](super::USAGE) shows.
    pub const USAGE: u8 = 2;
    /// This build has no release key.
    pub const NOT_PUBLISHED: u8 = 3;
    /// An earlier Backbone is installed, and was left in place.
    pub const EARLIER: u8 = 4;
    /// The manifest or its signature is missing or does not hold, as it
    /// can while the latest release is being replaced: download both again.
    pub const RETRY: u8 = 5;
    /// The release was refused.
    pub const REFUSED: u8 = 6;
}

/// How the commands are given, after the app's own `backbone-install`.
pub const USAGE: &str = "Usage: agent-interface backbone-install check --target TARGET\n       agent-interface backbone-install verify-manifest --target TARGET MANIFEST SIGNATURE [ARCHIVE]\n       agent-interface backbone-install install --target TARGET MANIFEST SIGNATURE ARCHIVE\n";

/// What the installer says when an earlier Backbone is in the way.
const EARLIER: &str = "An earlier Agent Backbone was found and left in place.";

/// The marker beside `backbone` that says this installer put it there. It
/// also records the version placed: the installed version when the owned
/// program cannot report its own.
const MARKER: &str = ".agent-interface-backbone";
const MARKER_HEADER: &str = "agent-interface backbone 1";

/// The bundle macOS archives hold, as it is named in `~/Applications`, and
/// its program.
const BUNDLE: &str = "Agent Backbone.app";
const BUNDLE_PROGRAM: &str = "Contents/MacOS/backbone";
/// The launcher layout's bundle runs this, which runs the program.
const LAUNCHER: &str = "Contents/MacOS/AgentBackbone";

/// The prefix of the folder a bundle is unpacked into, in `~/Applications`.
const STAGING: &str = ".agent-backbone.";

/// Backbone's login service on macOS, under the home folder. A launcher
/// bundle replacing a bundle that held the program has it rewritten.
const SERVICE: &str = "Library/LaunchAgents/dev.agent-backbone-rs.plist";

/// The texts every archive holds at its top level, which are installed
/// into [`Places::share`], never inside the program or the bundle.
const TEXTS: [&str; 2] = ["LICENSE", "THIRD-PARTY-NOTICES"];

/// The contents of [`TEXTS`], in the same order.
type Texts = [Vec<u8>; 2];

/// Runs the command `arguments` give, trusting the release key built into
/// this build. The app binary calls this with `minimum`, the lowest Agent
/// Backbone it works with; an older release is refused.
pub fn main(arguments: impl IntoIterator<Item = OsString>, minimum: &Version) -> ExitCode {
    run(arguments, RELEASE_KEY, minimum)
}

/// Runs the command `arguments` give, trusting `key`, and refusing a
/// release older than `minimum`. Only [`main`] passes the key of a shipped
/// build; the installer tests' example passes theirs.
pub fn run(
    arguments: impl IntoIterator<Item = OsString>,
    key: Option<&str>,
    minimum: &Version,
) -> ExitCode {
    let result =
        parse(arguments).and_then(|command| execute(&command, key, minimum, &Places::from_env()?));
    match result {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("{failure}");
            ExitCode::from(failure.status())
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Check {
        target: String,
    },
    VerifyManifest {
        target: String,
        manifest: PathBuf,
        signature: PathBuf,
        archive: Option<PathBuf>,
    },
    Install {
        target: String,
        manifest: PathBuf,
        signature: PathBuf,
        archive: PathBuf,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Usage(String),
    NotPublished,
    Earlier,
    Retry(String),
    Refused(String),
    Failed(String),
}

impl Failure {
    fn status(&self) -> u8 {
        match self {
            Failure::Usage(_) => status::USAGE,
            Failure::NotPublished => status::NOT_PUBLISHED,
            Failure::Earlier => status::EARLIER,
            Failure::Retry(_) => status::RETRY,
            Failure::Refused(_) => status::REFUSED,
            Failure::Failed(_) => status::FAILED,
        }
    }

    fn failed(what: impl fmt::Display) -> Failure {
        Failure::Failed(format!("Agent Backbone could not be installed: {what}."))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Usage(why) => write!(f, "backbone-install: {why}\n{USAGE}"),
            Failure::NotPublished => {
                f.write_str("Agent Backbone is not published yet, so it was not installed.")
            }
            Failure::Earlier => f.write_str(EARLIER),
            Failure::Retry(why) | Failure::Refused(why) | Failure::Failed(why) => f.write_str(why),
        }
    }
}

fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Command, Failure> {
    let usage = |why: &str| Failure::Usage(why.to_owned());
    let mut arguments = arguments.into_iter();
    let command = arguments
        .next()
        .ok_or_else(|| usage("a command is required"))?;
    let (mut target, mut files) = (None, Vec::new());
    while let Some(argument) = arguments.next() {
        if argument == "--target" && target.is_none() {
            target = Some(
                arguments
                    .next()
                    .and_then(|target| target.into_string().ok())
                    .filter(|target| !target.is_empty())
                    .ok_or_else(|| usage("--target needs a target"))?,
            );
        } else if argument.as_encoded_bytes().starts_with(b"-") {
            return Err(usage(&format!(
                "unknown option {}",
                argument.to_string_lossy()
            )));
        } else {
            files.push(PathBuf::from(argument));
        }
    }
    let required = || target.clone().ok_or_else(|| usage("--target is required"));
    match (command.to_str(), &mut files[..]) {
        (Some("check"), []) => Ok(Command::Check {
            target: required()?,
        }),
        (Some("verify-manifest"), [manifest, signature]) => Ok(Command::VerifyManifest {
            target: required()?,
            manifest: std::mem::take(manifest),
            signature: std::mem::take(signature),
            archive: None,
        }),
        (Some("verify-manifest"), [manifest, signature, archive]) => Ok(Command::VerifyManifest {
            target: required()?,
            manifest: std::mem::take(manifest),
            signature: std::mem::take(signature),
            archive: Some(std::mem::take(archive)),
        }),
        (Some("install"), [manifest, signature, archive]) => Ok(Command::Install {
            target: required()?,
            manifest: std::mem::take(manifest),
            signature: std::mem::take(signature),
            archive: std::mem::take(archive),
        }),
        (Some("check" | "verify-manifest" | "install"), _) => {
            Err(usage("the command's files are not as shown"))
        }
        _ => Err(usage(&format!(
            "unknown command {}",
            command.to_string_lossy()
        ))),
    }
}

/// How a target's archive is laid out, and so how Backbone is put in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    /// `backbone` and the [`TEXTS`]; `backbone` goes in `~/.local/bin`.
    Program,
    /// `Agent Backbone.app/` and the [`TEXTS`]; the bundle goes in
    /// `~/Applications`, and `~/.local/bin/backbone` links to its program.
    Bundle,
    /// `Agent Backbone.app/`, `backbone` and the [`TEXTS`]: the bundle only
    /// launches the program, which goes in [`Places::programs`];
    /// `~/.local/bin/backbone` links to it. Agent Backbone 0.2.1 and later.
    Launcher,
}

impl Layout {
    /// [`Layout::Program`], or [`Layout::Bundle`] for either layout with a
    /// bundle; the archive tells which.
    fn of(target: &str) -> Layout {
        if target.ends_with("-apple-darwin") {
            Layout::Bundle
        } else {
            Layout::Program
        }
    }
}

/// Where Backbone and its [`TEXTS`] go, and where an earlier Backbone's
/// login service is defined.
struct Places {
    home: PathBuf,
    bin: PathBuf,
    applications: PathBuf,
    share: PathBuf,
    /// `bin` in Backbone's folder, where the launcher layout's program goes.
    programs: PathBuf,
    service: PathBuf,
    earlier_services: [PathBuf; 2],
}

impl Places {
    fn from_env() -> Result<Places, Failure> {
        Places::from_variables(|name| std::env::var_os(name))
    }

    /// The places that the environment `variable` gives name.
    fn from_variables(variable: impl Fn(&str) -> Option<OsString>) -> Result<Places, Failure> {
        let absolute = |name| {
            variable(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home =
            absolute("HOME").ok_or_else(|| Failure::failed("HOME is not an absolute path"))?;
        let config = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let mut places = Places::new(&home, &config, &data);
        // Backbone's folder, as Backbone itself finds it.
        if let Some(folder) = absolute("BACKBONE_DIR") {
            places.programs = folder.join("bin");
        }
        Ok(places)
    }

    fn new(home: &Path, config: &Path, data: &Path) -> Places {
        Places {
            home: home.to_path_buf(),
            bin: home.join(".local/bin"),
            applications: home.join("Applications"),
            share: data.join("agent-backbone"),
            programs: data.join("backbone/bin"),
            service: home.join(SERVICE),
            // The earlier, Python service's, on macOS and on Linux. The Rust
            // service's are named agent-backbone-rs and are not in the way.
            earlier_services: [
                home.join("Library/LaunchAgents/dev.agent-backbone.plist"),
                config.join("systemd/user/agent-backbone.service"),
            ],
        }
    }

    fn program(&self) -> PathBuf {
        self.bin.join("backbone")
    }

    fn marker(&self) -> PathBuf {
        self.bin.join(MARKER)
    }

    fn bundle(&self) -> PathBuf {
        self.applications.join(BUNDLE)
    }

    fn bundle_program(&self) -> PathBuf {
        self.bundle().join(BUNDLE_PROGRAM)
    }

    fn launcher_program(&self) -> PathBuf {
        self.programs.join("backbone")
    }

    /// The program `~/.local/bin/backbone` links to with `layout`.
    fn linked(&self, layout: Layout) -> PathBuf {
        match layout {
            Layout::Launcher => self.launcher_program(),
            Layout::Program | Layout::Bundle => self.bundle_program(),
        }
    }

    /// The marker's lines that name `layout`'s places, after its version.
    fn marker_lines(&self, layout: Layout) -> Vec<Vec<u8>> {
        let line =
            |key: &str, path: PathBuf| [key.as_bytes(), path.as_os_str().as_bytes()].concat();
        match layout {
            Layout::Program => Vec::new(),
            Layout::Bundle => vec![
                line("link ", self.program()),
                line("bundle ", self.bundle()),
            ],
            Layout::Launcher => vec![
                line("link ", self.program()),
                line("bundle ", self.bundle()),
                line("program ", self.launcher_program()),
            ],
        }
    }
}

fn execute(
    command: &Command,
    key: Option<&str>,
    minimum: &Version,
    places: &Places,
) -> Result<String, Failure> {
    match command {
        Command::Check { target } => {
            trusted(key)?;
            installed(places, Layout::of(target))?;
            Ok(String::new())
        }
        Command::VerifyManifest {
            target,
            manifest,
            signature,
            archive,
        } => {
            // A build with no release key changes nothing.
            trusted(key)?;
            // Staging the archive needs `~/Applications` to itself.
            let held = match archive {
                Some(_) => hold(places, Layout::of(target))?,
                None => None,
            };
            // An earlier Backbone may still be in place: the installer
            // verifies the release before removing it, and `install` refuses
            // while it is there.
            let manifest = verified(
                key,
                minimum,
                places,
                Layout::of(target),
                manifest,
                signature,
                true,
            )?;
            let name = manifest.artifact(target).map_err(refused)?;
            // The installer puts the name in a download URL.
            if name.starts_with('.')
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
            {
                return Err(Failure::Refused(format!(
                    "Agent Backbone's release was refused: its archive name {name:?} is not a plain file name."
                )));
            }
            if let Some(archive) = archive {
                let archive = read_archive(archive)?;
                let release = manifest.check(target, &archive).map_err(refused)?;
                unpacks(
                    places,
                    held.as_ref(),
                    &archive,
                    Layout::of(target),
                    &release.version,
                )?;
            }
            Ok(format!("{}\n{name}\n", manifest.version()))
        }
        Command::Install {
            target,
            manifest,
            signature,
            archive,
        } => {
            let layout = Layout::of(target);
            trusted(key)?;
            let held = hold(places, layout)?;
            let manifest = verified(key, minimum, places, layout, manifest, signature, false)?;
            let archive = read_archive(archive)?;
            let release = manifest.check(target, &archive).map_err(refused)?;
            match layout {
                Layout::Program => place(places, &archive, &release.version)?,
                Layout::Bundle | Layout::Launcher => {
                    let held = held.as_ref().expect("held with the bundle's layouts");
                    place_bundle(places, held, &archive, &release.version)?
                }
            }
            Ok(format!("{}\n", release.version))
        }
    }
}

/// Holds `~/Applications` for the rest of this run with the bundle's
/// layouts, so that no other run stages or sweeps there meanwhile: an
/// exclusive lock on the folder itself, which ends with the process. A
/// link there is refused, so the lock is the folder's own.
fn hold(places: &Places, layout: Layout) -> Result<Option<File>, Failure> {
    if layout == Layout::Program {
        return Ok(None);
    }
    let folder = &places.applications;
    applications(places)?;
    create_synced(places, folder)?;
    let found = fs::symlink_metadata(folder).map_err(|error| unreadable(folder, &error))?;
    if !found.is_dir() {
        return Err(not_a_folder(places));
    }
    let opened = File::open(folder).map_err(Failure::failed)?;
    let metadata = opened.metadata().map_err(Failure::failed)?;
    // Replaced by a link between the two looks.
    if (metadata.dev(), metadata.ino()) != (found.dev(), found.ino()) {
        return Err(not_a_folder(places));
    }
    match opened.try_lock() {
        Ok(()) => Ok(Some(opened)),
        Err(fs::TryLockError::WouldBlock) => Err(Failure::failed(
            "another installation of Agent Backbone is running; wait for it to finish, then run the installer again",
        )),
        Err(fs::TryLockError::Error(error)) => Err(Failure::failed(error)),
    }
}

/// Refuses an `~/Applications` that is there but is not a folder of its own:
/// a link, even to a folder, or anything else. A missing one is made later.
fn applications(places: &Places) -> Result<(), Failure> {
    match exists(&places.applications)? {
        Some(metadata) if !metadata.is_dir() => Err(not_a_folder(places)),
        _ => Ok(()),
    }
}

fn not_a_folder(places: &Places) -> Failure {
    Failure::failed(format_args!(
        "{} is a link or not a folder; make it a folder, then run the installer again",
        places.applications.display()
    ))
}

/// This account's user ID, from a file it makes where nothing it checks
/// lies: a new file belongs to the account that made it.
fn own() -> Result<u32, Failure> {
    let file = tempfile::tempfile().map_err(Failure::failed)?;
    Ok(file.metadata().map_err(Failure::failed)?.uid())
}

/// The run's unpacking folder in `~/Applications`. It is removed with the
/// guard only while `~/Applications` is still the folder `held` locks:
/// otherwise it stays in the folder that was moved, with the name a later
/// run sweeps, and nothing is removed by its path from the folder now there.
struct Staging<'a> {
    places: &'a Places,
    held: &'a File,
    folder: Option<tempfile::TempDir>,
}

impl<'a> Staging<'a> {
    fn new(places: &'a Places, held: &'a File) -> Result<Staging<'a>, Failure> {
        let folder = tempfile::Builder::new()
            .prefix(STAGING)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&places.applications)
            .map_err(Failure::failed)?;
        Ok(Staging {
            places,
            held,
            folder: Some(folder),
        })
    }

    fn path(&self) -> &Path {
        self.folder.as_ref().expect("until dropped").path()
    }

    /// Leaves the folder in place for good, and returns where it is.
    fn keep(&mut self) -> PathBuf {
        self.folder.take().expect("until dropped").keep()
    }
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if let Some(folder) = self.folder.take()
            && unmoved(self.places, self.held).is_err()
        {
            let _ = folder.keep();
        }
    }
}

/// Refuses when `~/Applications` is no longer the folder `held` locks: moved,
/// replaced or made a link since [`hold`] took it.
fn unmoved(places: &Places, held: &File) -> Result<(), Failure> {
    let folder = &places.applications;
    let locked = held.metadata().map_err(Failure::failed)?;
    let same = fs::symlink_metadata(folder).is_ok_and(|found| {
        found.is_dir() && (found.dev(), found.ino()) == (locked.dev(), locked.ino())
    });
    if !same {
        return Err(Failure::failed(format_args!(
            "{} was moved or replaced while Agent Backbone was being installed there, so the installation stopped; run the installer again",
            folder.display()
        )));
    }
    Ok(())
}

/// Whether `archive` passes the checks `install` makes as it unpacks it,
/// staged where `install` stages it and then removed, so a destination
/// that cannot take it is refused before anything is replaced: each folder
/// `install` writes must take a new file and open to be synced, and its
/// texts must not land on folders.
///
/// With the bundle's layouts `held` is `~/Applications`, which [`hold`]
/// made and locked.
fn unpacks(
    places: &Places,
    held: Option<&File>,
    archive: &[u8],
    layout: Layout,
    release: &Version,
) -> Result<(), Failure> {
    let own = own()?;
    for folder in [&places.bin, &places.share] {
        create_synced(places, folder)?;
        // Checked before anything is made in it.
        if folder == &places.bin {
            yours(folder, own, layout)?;
        }
        File::open(folder)
            .and_then(|_| {
                tempfile::Builder::new()
                    .prefix(".backbone.")
                    .tempfile_in(folder)
            })
            .map_err(Failure::failed)?;
    }
    // Renamed over: a link is replaced, a folder is not.
    let replaced = TEXTS.iter().map(|name| places.share.join(name));
    for path in replaced.chain([places.marker()]) {
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(Failure::failed(format_args!(
                "{} is a folder",
                path.display()
            )));
        }
    }
    match layout {
        Layout::Program => {
            stage(places, archive, release)?;
        }
        Layout::Bundle | Layout::Launcher => {
            let held = held.expect("held with the bundle's layouts");
            unmoved(places, held)?;
            yours(&places.applications, own, layout)?;
            fs::read_dir(&places.applications).map_err(Failure::failed)?;
            let staging = Staging::new(places, held)?;
            if unpack_bundle(archive, staging.path())?.1 == Layout::Launcher {
                stage_program(places, &staging.path().join("backbone"), release)?;
                File::open(&places.programs).map_err(Failure::failed)?;
            } else {
                reports(&staging.path().join(BUNDLE).join(BUNDLE_PROGRAM), release)?;
            }
            // The program staged may have run while `~/Applications` was
            // replaced: what was checked is then not where `install` goes.
            unmoved(places, held)?;
        }
    }
    Ok(())
}

fn read_archive(archive: &Path) -> Result<Vec<u8>, Failure> {
    fs::read(archive)
        .map_err(|error| Failure::failed(format_args!("its archive cannot be read: {error}")))
}

fn trusted(key: Option<&str>) -> Result<TrustedKey, Failure> {
    TrustedKey::from_base64(key.ok_or(Failure::NotPublished)?).map_err(Failure::failed)
}

/// The version of the Backbone this installer put in place with `layout`,
/// `None` when there is none, or [`Failure::Earlier`] when another is in
/// the way.
///
/// With the bundle, an owned link that leads to a missing program, or a
/// missing link with no program in the bundle, is no installed version: an
/// interrupted run left it, and a rerun completes it. A missing link with
/// the bundle's program in place is that program's version, so an older
/// release stays refused. The link may lead to either layout's program while
/// a launcher bundle replaces a bundle that held the program; once the
/// launcher layout's program is placed, its version is the installed one.
/// A program where that layout puts it is the installer's only under its
/// marker. An owned program that cannot report its version, as one an
/// earlier installer placed without running it, has the version the marker
/// records: the lowest it can be, since `backbone upgrade` only moves on.
fn installed(places: &Places, layout: Layout) -> Result<Option<Version>, Failure> {
    // Checked first, so a folder that cannot be used is refused before an
    // earlier Backbone is removed for it, and before a marker or program in
    // a folder other accounts can change is trusted or run.
    let mut folders = vec![&places.bin];
    if matches!(layout, Layout::Bundle | Layout::Launcher) {
        applications(places)?;
        folders.push(&places.applications);
    }
    let own = own()?;
    for folder in folders {
        if folder.exists() {
            yours(folder, own, layout)?;
        }
    }
    if matches!(layout, Layout::Bundle | Layout::Launcher) {
        separate(places)?;
    }
    for service in &places.earlier_services {
        if exists(service)?.is_some() {
            return Err(Failure::Earlier);
        }
    }
    let program = places.program();
    let found = exists(&program)?;
    match layout {
        Layout::Program => {
            let Some(metadata) = found else {
                return Ok(None);
            };
            let Some(Some((Layout::Program, recorded))) = marked(places, own)? else {
                return Err(Failure::Earlier);
            };
            if !metadata.is_file() {
                return Err(Failure::Earlier);
            }
            alone(&program, &metadata, own)?;
            Ok(Some(version(&program).unwrap_or(recorded)))
        }
        Layout::Bundle | Layout::Launcher => {
            let owned = marked(places, own)?;
            let bundle = exists(&places.bundle())?;
            if bundle.as_ref().is_some_and(|bundle| !bundle.is_dir()) {
                return Err(Failure::Earlier);
            }
            let placed = exists(&places.launcher_program())?;
            let recorded = match owned {
                None if found.is_none() && bundle.is_none() && placed.is_none() => {
                    return Ok(None);
                }
                Some(Some((Layout::Launcher, recorded))) => recorded,
                Some(Some((Layout::Bundle, recorded))) if placed.is_none() => recorded,
                _ => return Err(Failure::Earlier),
            };
            let target = match &found {
                Some(metadata) => {
                    let target = metadata
                        .is_symlink()
                        .then(|| fs::read_link(&program))
                        .transpose()
                        .map_err(|error| unreadable(&program, &error))?;
                    let Some(target) = target.filter(|target| {
                        *target == places.bundle_program() || *target == places.launcher_program()
                    }) else {
                        return Err(Failure::Earlier);
                    };
                    Some(target)
                }
                None => None,
            };
            if let Some(target) = &target
                && program_at(places, own, target)?.is_some_and(|metadata| !metadata.is_file())
            {
                return Err(Failure::Earlier);
            }
            // Without a link, the bundle's own program, if it holds one.
            let target = match placed {
                Some(_) => places.launcher_program(),
                None => target.unwrap_or_else(|| places.bundle_program()),
            };
            if target == places.launcher_program() && places.programs.exists() {
                programs_yours(places, own)?;
            }
            let Some(metadata) = program_at(places, own, &target)? else {
                return Ok(None);
            };
            if !metadata.is_file() {
                return Err(Failure::Earlier);
            }
            Ok(Some(version(&target).unwrap_or(recorded)))
        }
    }
}

/// A marker's layout and the version it records, as [`marked`] reads it.
type Marked = Option<Option<(Layout, Version)>>;

/// The layout whose places the marker names, with the version it records,
/// `Some(None)` when it names none of them, or `None` when there is no
/// marker. A marker that is not a regular file, or does not start with
/// [`MARKER_HEADER`] and the version placed, names none. One that another
/// account owns, or its group or other accounts can write, is refused.
fn marked(places: &Places, own: u32) -> Result<Marked, Failure> {
    let path = places.marker();
    let Some(metadata) = exists(&path)? else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Ok(Some(None));
    }
    // Another account must not be able to say a program is this installer's.
    alone(&path, &metadata, own)?;
    let marker = fs::read(&path).map_err(|error| unreadable(&path, &error))?;
    let mut lines = marker.split(|&byte| byte == b'\n');
    let recorded = (lines.next() == Some(MARKER_HEADER.as_bytes()))
        .then(|| lines.next())
        .flatten()
        .and_then(|line| line.strip_prefix(b"version "))
        .and_then(|version| std::str::from_utf8(version).ok())
        .and_then(|version| Version::parse(version).ok());
    let Some(recorded) = recorded else {
        return Ok(Some(None));
    };
    let lines: Vec<&[u8]> = lines
        .filter(|line| {
            [&b"link "[..], b"bundle ", b"program "]
                .iter()
                .any(|key| line.starts_with(key))
        })
        .collect();
    Ok(Some(
        [Layout::Program, Layout::Bundle, Layout::Launcher]
            .into_iter()
            .find(|&layout| lines == places.marker_lines(layout))
            .map(|layout| (layout, recorded)),
    ))
}

/// Makes `folder`, if missing, with any missing folder above it, each with
/// mode 0755, which a umask can only narrow, so a folder it makes passes
/// [`yours`] whatever the umask; and syncs the folder that holds `folder` and
/// each one it made, so their entries are on disk before anything in them
/// is. `folder` itself may have been made by an earlier run that stopped.
/// Under the home folder it syncs every folder up to the home folder, made
/// now or not: the shell installer makes `~/Applications` and `~/.local/bin`
/// before these commands run.
fn create_synced(places: &Places, folder: &Path) -> Result<(), Failure> {
    let mut made = Vec::new();
    let mut missing = Some(folder);
    while let Some(path) = missing
        && exists(path)?.is_none()
    {
        made.push(path);
        missing = path.parent();
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(folder)
        .map_err(Failure::failed)?;
    for path in folder.ancestors() {
        let under_home = path.starts_with(&places.home) && path != places.home;
        let synced = path == folder || made.contains(&path) || under_home;
        let Some(parent) = path.parent().filter(|_| synced) else {
            break;
        };
        File::open(parent)
            .and_then(|parent| parent.sync_all())
            .map_err(Failure::failed)?;
    }
    Ok(())
}

/// The metadata of `program` itself, or `None` when nothing is there. The
/// bundle's program is reached with no link at any step: a link, or a file
/// where a folder goes, inside the bundle is not this installer's, and a
/// missing folder there is nothing. Each folder on the way, and a program
/// that is a file, must be this account's, `own`, alone: owned by it, with
/// no group or other write.
fn program_at(places: &Places, own: u32, program: &Path) -> Result<Option<fs::Metadata>, Failure> {
    if program == places.bundle_program() {
        let bundle = places.bundle();
        for folder in [
            bundle.clone(),
            bundle.join("Contents"),
            bundle.join("Contents/MacOS"),
        ] {
            match exists(&folder)? {
                None => return Ok(None),
                Some(metadata) if !metadata.is_dir() => return Err(Failure::Earlier),
                Some(metadata) => alone(&folder, &metadata, own)?,
            }
        }
    }
    let found = exists(program)?;
    if let Some(metadata) = &found
        && metadata.is_file()
    {
        alone(program, metadata, own)?;
    }
    Ok(found)
}

/// Refuses `path` unless this account, `own`, owns it and neither its group
/// nor other accounts can write to it.
fn alone(path: &Path, metadata: &fs::Metadata, own: u32) -> Result<(), Failure> {
    if metadata.uid() != own || metadata.mode() & 0o022 != 0 {
        return Err(Failure::failed(format_args!(
            "other accounts can change {}; make it yours alone (chmod go-w), then run the installer again",
            path.display()
        )));
    }
    Ok(())
}

/// The metadata of `path` itself, or `None` when nothing is there.
fn exists(path: &Path) -> Result<Option<fs::Metadata>, Failure> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(path, &error)),
    }
}

fn unreadable(path: &Path, error: &io::Error) -> Failure {
    Failure::failed(format_args!("{} cannot be read: {error}", path.display()))
}

/// The most `--version` output [`version`] reads.
const OUTPUT: u64 = 4096;

/// The version `program --version` reports, as `backbone X.Y.Z`, within 10
/// seconds for both its exit and its output: a program that leaves a helper
/// holding its output open is refused too, and so is output longer than 4
/// KiB.
fn version(program: &Path) -> Result<Version, Failure> {
    let unreadable = |why: &dyn fmt::Display| {
        Failure::Refused(format!(
            "Agent Backbone was left unchanged: the version of {} cannot be read: {why}.",
            program.display()
        ))
    };
    let mut child = spawn(
        std::process::Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .map_err(|error| unreadable(&error))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let late = || unreadable(&"it did not answer within 10 seconds");
    // Read as it runs, on a thread the deadline can leave behind.
    let stdout = child.stdout.take().expect("piped");
    let (sender, output) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut output = Vec::new();
        // One byte more than is kept, to tell output that is too long.
        let read = stdout.take(OUTPUT + 1).read_to_end(&mut output);
        let _ = sender.send(read.map(|_| output));
    });
    let status = finish(
        &mut child,
        deadline.saturating_duration_since(Instant::now()),
    )
    .map_err(|error| unreadable(&error))?
    .ok_or_else(late)?;
    let output = output
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| late())?
        .map_err(|error| unreadable(&error))?;
    if output.len() as u64 > OUTPUT {
        return Err(unreadable(&"it reported more than 4 KiB"));
    }
    let output = String::from_utf8_lossy(&output);
    let reported = output.trim_end();
    reported
        .strip_prefix("backbone ")
        .filter(|_| status.success())
        .and_then(|version| Version::parse(version).ok())
        .ok_or_else(|| unreadable(&format_args!("it reported {reported:?}")))
}

/// Starts `command`.
fn spawn(command: &mut std::process::Command) -> io::Result<std::process::Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            // Another thread's child can hold the program open for writing
            // until it execs; only the tests run threads.
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(10));
            }
            spawned => return spawned,
        }
    }
}

/// Waits for `child` to exit, for `limit` at most, or stops it and returns
/// `None`.
fn finish(
    child: &mut std::process::Child,
    limit: Duration,
) -> io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(Some(status)),
            None if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
        }
    }
}

/// The release the manifest and its signature name, checked against the
/// installed version and with `minimum`, the lowest Agent Backbone the app
/// works with. With `earlier`, an earlier Backbone in the way counts as
/// nothing installed.
fn verified(
    key: Option<&str>,
    minimum: &Version,
    places: &Places,
    layout: Layout,
    manifest: &Path,
    signature: &Path,
    earlier: bool,
) -> Result<VerifiedManifest, Failure> {
    let key = trusted(key)?;
    let installed = match installed(places, layout) {
        Err(Failure::Earlier) if earlier => None,
        installed => installed?,
    };
    let unreadable = |what: &str, error: io::Error| {
        Failure::Retry(format!(
            "Agent Backbone's release {what} cannot be read: {error}."
        ))
    };
    let manifest = fs::read(manifest).map_err(|error| unreadable("manifest", error))?;
    let signature =
        fs::read_to_string(signature).map_err(|error| unreadable("signature", error))?;
    let floor = installed.unwrap_or(Version::new(0, 0, 0));
    let manifest =
        backbone_release::verify_manifest(&manifest, &signature, &key, &floor).map_err(refused)?;
    // Full semantic precedence, as the app compares a running service's
    // version: a pre-release of the minimum is older than it.
    if manifest.version() < minimum {
        return Err(Failure::Refused(format!(
            "Agent Backbone's release was refused: it is {}, and this Agent Interface needs {minimum} or newer.",
            manifest.version()
        )));
    }
    Ok(manifest)
}

fn refused(refusal: Refusal) -> Failure {
    let why = format!("Agent Backbone's release was refused: {refusal}.");
    match refusal {
        Refusal::UnreadableSignature | Refusal::WrongKey | Refusal::BadSignature => {
            Failure::Retry(why)
        }
        _ => Failure::Refused(why),
    }
}

/// Unpacks `backbone` from `archive` beside its destination, checks that it
/// runs and reports `version`, and renames it into place.
///
/// The texts, then the marker, are written first, so an interruption
/// leaves either no program, or one this installer owns: the one it
/// replaced, which the marker already covered, or the new one.
fn place(places: &Places, archive: &[u8], version: &Version) -> Result<(), Failure> {
    create_synced(places, &places.bin)?;
    // Opened before anything is replaced, so a folder that cannot be
    // synced, as one its owner can write but not read, changes nothing.
    let bin = File::open(&places.bin).map_err(Failure::failed)?;
    let (staged, texts) = stage(places, archive, version)?;
    write_texts(places, &texts)?;
    let first = !places.program().exists();
    write_marker(places, version, Layout::Program)?;
    // The file that ran, from a folder only this account can change.
    if let Err(error) = fs::rename(staged.path().join("backbone"), places.program()) {
        if first {
            let _ = fs::remove_file(places.marker());
        }
        return Err(Failure::failed(error));
    }
    bin.sync_all().map_err(Failure::failed)
}

/// Unpacks `backbone` from `archive` as `backbone` in a new folder beside
/// its destination that only this account can change, with mode 0755, and
/// checks that it runs there and reports `release`. Its destination's
/// folder must pass [`yours`].
fn stage(
    places: &Places,
    archive: &[u8],
    release: &Version,
) -> Result<(tempfile::TempDir, Texts), Failure> {
    yours(&places.bin, own()?, Layout::Program)?;
    let staged = tempfile::Builder::new()
        .prefix(".backbone.")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&places.bin)
        .map_err(Failure::failed)?;
    let path = staged.path().join("backbone");
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(Failure::failed)?;
    let texts = unpack(archive, &mut file)?;
    file.set_permissions(fs::Permissions::from_mode(0o755))
        .and_then(|()| file.sync_all())
        .map_err(Failure::failed)?;
    // Closed for writing, so it can run.
    drop(file);
    reports(&path, release)?;
    Ok((staged, texts))
}

/// Refuses `folder`, where a new program is staged and run, unless this
/// account, `own`, owns it and other accounts cannot write to it. With the
/// bundle's layouts, on macOS, its group must not write to it either: the
/// accounts there share the group `staff`.
fn yours(folder: &Path, own: u32, layout: Layout) -> Result<(), Failure> {
    // On Linux a group may write to it: by default each account has a group
    // of its own and umask 002, and whoever can write to the folder could
    // replace the installed program anyway.
    let (writers, change) = match layout {
        Layout::Program => (0o002, "o-w"),
        Layout::Bundle | Layout::Launcher => (0o022, "go-w"),
    };
    let metadata = fs::metadata(folder).map_err(Failure::failed)?;
    if metadata.uid() != own || metadata.mode() & writers != 0 {
        return Err(Failure::failed(format_args!(
            "other accounts can change {}; make it yours alone (chmod {change}), then run the installer again",
            folder.display()
        )));
    }
    Ok(())
}

/// Copies `backbone` from `archive` to `out`, and returns the [`TEXTS`].
/// The archive holds exactly `backbone` and the texts, as regular files
/// with no folder above them; anything else is refused.
fn unpack(archive: &[u8], out: &mut File) -> Result<Texts, Failure> {
    let refused =
        |why: String| Failure::Refused(format!("Agent Backbone's archive was refused: {why}."));
    let unreadable = |error: io::Error| refused(format!("it cannot be read: {error}"));
    let mut entries = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let mut program = false;
    let mut texts: [Option<Vec<u8>>; 2] = Default::default();
    for entry in entries.entries().map_err(unreadable)? {
        let mut entry = entry.map_err(unreadable)?;
        let path = entry.path_bytes().into_owned();
        let name = String::from_utf8_lossy(&path).into_owned();
        if !entry.header().entry_type().is_file() {
            return Err(refused(format!("{name:?} is not a regular file")));
        }
        let text = TEXTS.iter().position(|text| text.as_bytes() == path);
        match (&path[..], text) {
            (b"backbone", _) if !program => {
                copy(&mut entry, out)?;
                program = true;
            }
            (_, Some(index)) if texts[index].is_none() => {
                texts[index] = Some(read_text(&mut entry)?);
            }
            _ => {
                return Err(refused(format!(
                    "it holds {name:?}, which is not one of its three files"
                )));
            }
        }
    }
    match (program, texts) {
        (true, [Some(license), Some(notices)]) => Ok([license, notices]),
        _ => Err(refused(
            "it does not hold all of backbone, LICENSE and THIRD-PARTY-NOTICES".into(),
        )),
    }
}

/// Unpacks `Agent Backbone.app` from `archive` into a folder beside its
/// destination, renames it into place, then links `~/.local/bin/backbone`
/// to its program by renaming a new link over it. With the launcher
/// layout, the program is renamed into [`Places::programs`] first, and
/// Backbone's login service, when it has one, is installed again by the
/// new program, so that it runs through the new bundle.
///
/// The texts, then the marker, are written first, so an interruption
/// leaves Backbone installed, or something [`installed`] owns and counts
/// as no version, which a rerun completes. A bundle already in place is
/// renamed into the folder, and removed with it.
fn place_bundle(
    places: &Places,
    held: &File,
    archive: &[u8],
    version: &Version,
) -> Result<(), Failure> {
    // `~/Applications` is [`hold`]'s to make.
    create_synced(places, &places.bin)?;
    separate(places)?;
    unmoved(places, held)?;
    let own = own()?;
    yours(&places.bin, own, Layout::Bundle)?;
    yours(&places.applications, own, Layout::Bundle)?;
    let mut staging = Staging::new(places, held)?;
    let (texts, layout) = unpack_bundle(archive, staging.path())?;
    let program = match layout {
        Layout::Launcher => Some(stage_program(
            places,
            &staging.path().join("backbone"),
            version,
        )?),
        Layout::Program | Layout::Bundle => {
            reports(&staging.path().join(BUNDLE).join(BUNDLE_PROGRAM), version)?;
            None
        }
    };
    // Opened before anything is replaced, so a folder that cannot be
    // synced changes nothing.
    let mut directories = vec![&places.applications, &places.bin];
    if layout == Layout::Launcher {
        directories.push(&places.programs);
    }
    let directories = directories
        .into_iter()
        .map(File::open)
        .collect::<io::Result<Vec<File>>>()
        .map_err(Failure::failed)?;
    // `~/Applications` is looked up by its path again from here on: each
    // step that changes something first checks it is still the folder held.
    unmoved(places, held)?;
    write_texts(places, &texts)?;
    let (link, bundle) = (places.program(), places.bundle());
    let replaced = exists(&bundle)?.is_some();
    let first = !replaced
        && exists(&link)?.is_none()
        && (layout != Layout::Launcher || exists(&places.launcher_program())?.is_none());
    write_marker(places, version, layout)?;
    if let Some(program) = program
        && let Err(error) = program.persist(places.launcher_program())
    {
        if first {
            let _ = fs::remove_file(places.marker());
        }
        return Err(Failure::failed(error.error));
    }
    let aside = staging.path().join("previous");
    if replaced {
        unmoved(places, held)?;
        fs::rename(&bundle, &aside).map_err(Failure::failed)?;
    }
    let renamed = match unmoved(places, held) {
        // Nothing goes back into a folder that replaced the one held, and
        // the folder holding the bundle set aside is never removed.
        Err(failure) => {
            if replaced {
                staging.keep();
            }
            Err(failure)
        }
        Ok(()) => fs::rename(staging.path().join(BUNDLE), &bundle).map_err(|error| {
            let failure = Failure::failed(error);
            if !replaced {
                return failure;
            }
            let restored = unmoved(places, held)
                .and_then(|()| fs::rename(&aside, &bundle).map_err(Failure::failed));
            if restored.is_ok() {
                return failure;
            }
            let kept = staging.keep().join("previous");
            Failure::failed(format_args!(
                "the new bundle could not be put in place, and the previous one could not be put back; it is kept in {}: move it to {}, then run the installer again",
                kept.display(),
                bundle.display()
            ))
        }),
    };
    if let Err(failure) = renamed {
        // The marker goes only with the program it owns.
        if first
            && (layout != Layout::Launcher || fs::remove_file(places.launcher_program()).is_ok())
        {
            let _ = fs::remove_file(places.marker());
        }
        return Err(failure);
    }
    tempfile::Builder::new()
        .prefix(".backbone.")
        .make_in(&places.bin, |path| {
            std::os::unix::fs::symlink(places.linked(layout), path)
        })
        .and_then(|new| new.persist(&link).map_err(|error| error.error))
        .map_err(Failure::failed)?;
    for directory in directories {
        directory.sync_all().map_err(Failure::failed)?;
    }
    // Only now that the new bundle is in place: an interrupted run can
    // have left the previous one in its folder.
    unmoved(places, held)?;
    sweep(&places.applications, staging.path())?;
    if layout == Layout::Launcher && exists(&places.service)?.is_some() {
        reinstall_service(&places.launcher_program())?;
    }
    Ok(())
}

/// Refuses a Backbone folder whose program would be the link or the
/// marker or lie under either, lie inside the bundle or a folder [`sweep`] removes, or not be
/// written in the marker's lines. The
/// places are compared as the file system finds them: through links and
/// `..`, and without regard to case, as macOS compares names by default.
fn separate(places: &Places) -> Result<(), Failure> {
    let program = places.launcher_program();
    let lines = [places.program(), places.bundle(), program.clone()];
    let refused = || {
        Failure::failed(format_args!(
            "its program cannot go in {}; set BACKBONE_DIR to another folder",
            program.display()
        ))
    };
    if lines
        .iter()
        .any(|path| path.as_os_str().as_bytes().contains(&b'\n'))
    {
        return Err(refused());
    }
    let found = real(&places.programs)?.join("backbone");
    let bin = real(&places.bin)?;
    let (link, marker) = (bin.join("backbone"), bin.join(MARKER.to_lowercase()));
    let applications = real(&places.applications)?;
    let swept = found
        .strip_prefix(&applications)
        .ok()
        .and_then(|inside| inside.components().next())
        .is_some_and(|first| first.as_os_str().as_bytes().starts_with(STAGING.as_bytes()));
    if found.starts_with(&link)
        || found.starts_with(&marker)
        || found.starts_with(applications.join(BUNDLE.to_lowercase()))
        || swept
    {
        return Err(refused());
    }
    Ok(())
}

/// `directory` as the file system finds it, in lower case: its nearest
/// existing folder resolved, with the rest of its path, which must hold no
/// `.` or `..`, after it.
fn real(directory: &Path) -> Result<PathBuf, Failure> {
    let mut rest = Vec::new();
    let mut existing = directory;
    let resolved = loop {
        match fs::canonicalize(existing) {
            Ok(resolved) => break resolved,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match (existing.parent(), existing.components().next_back()) {
                    (Some(parent), Some(std::path::Component::Normal(name))) => {
                        rest.push(name);
                        existing = parent;
                    }
                    _ => {
                        return Err(Failure::failed(format_args!(
                            "{} is not a plain path",
                            directory.display()
                        )));
                    }
                }
            }
            Err(error) => return Err(unreadable(existing, &error)),
        }
    };
    let path = rest
        .iter()
        .rev()
        .fold(resolved, |path, name| path.join(name));
    Ok(PathBuf::from(path.to_string_lossy().to_lowercase()))
}

/// Copies the launcher layout's program from `unpacked` to a file beside
/// its destination, with mode 0755, and checks that it runs there and
/// reports `release`.
fn stage_program(
    places: &Places,
    unpacked: &Path,
    release: &Version,
) -> Result<tempfile::TempPath, Failure> {
    create_synced(places, &places.programs)?;
    // Checked before anything is made in it.
    programs_yours(places, own()?)?;
    let mut program = tempfile::Builder::new()
        .prefix(".backbone.")
        .tempfile_in(&places.programs)
        .map_err(Failure::failed)?;
    File::open(unpacked)
        .and_then(|mut unpacked| io::copy(&mut unpacked, program.as_file_mut()))
        .and_then(|_| {
            program
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o755))
        })
        .and_then(|()| program.as_file().sync_all())
        .map_err(Failure::failed)?;
    // Closed for writing, so it can run.
    let program = program.into_temp_path();
    reports(&program, release)?;
    Ok(program)
}

/// Refuses the launcher layout's program folder unless this account, `own`,
/// owns it and neither its group nor other accounts can write to it, so its
/// program is not replaced between its check and its rename, or after.
/// Access control lists are not checked.
fn programs_yours(places: &Places, own: u32) -> Result<(), Failure> {
    let folder = fs::metadata(&places.programs).map_err(Failure::failed)?;
    if folder.uid() != own || folder.mode() & 0o022 != 0 {
        return Err(Failure::failed(format_args!(
            "other accounts can change {}; make it yours alone or set BACKBONE_DIR to another folder",
            places.programs.display()
        )));
    }
    Ok(())
}

/// Refuses `program` unless it runs and reports `release` for `--version`.
fn reports(program: &Path, release: &Version) -> Result<(), Failure> {
    let reported = version(program)?;
    if reported != *release {
        return Err(Failure::Refused(format!(
            "Agent Backbone's archive was refused: its program reports {reported}, not {release}."
        )));
    }
    Ok(())
}

/// Has `program` install Backbone's login service again, so that it runs
/// through the bundle now in place.
fn reinstall_service(program: &Path) -> Result<(), Failure> {
    let failed = |why: &dyn fmt::Display| {
        Failure::failed(format_args!(
            "its login service could not be updated ({why}); run `backbone service install`"
        ))
    };
    let mut child = spawn(
        std::process::Command::new(program)
            .args(["service", "install"])
            .stdin(Stdio::null())
            // The installer reads the version from this command's output.
            .stdout(Stdio::null()),
    )
    .map_err(|error| failed(&error))?;
    match finish(&mut child, Duration::from_secs(120)).map_err(|error| failed(&error))? {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(failed(&status)),
        None => Err(failed(&"it did not finish within 2 minutes")),
    }
}

/// Removes the folders that interrupted runs left in `applications`, all but
/// this run's `own`. A link or file with the same prefix is not this
/// installer's, and stays. Run only under [`hold`], so no other run is
/// using one.
fn sweep(applications: &Path, own: &Path) -> Result<(), Failure> {
    for entry in fs::read_dir(applications).map_err(Failure::failed)? {
        let entry = entry.map_err(Failure::failed)?;
        if entry.file_name().as_bytes().starts_with(STAGING.as_bytes())
            && entry.path() != own
            && entry.file_type().map_err(Failure::failed)?.is_dir()
        {
            // One that cannot be removed is no reason to stop.
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

/// Unpacks `Agent Backbone.app` from `archive` into `directory`, and
/// returns the [`TEXTS`] and the archive's layout.
/// The archive holds the texts, and folders and regular files under
/// `Agent Backbone.app/`, each once, by plain relative paths, with the
/// program either inside the bundle ([`Layout::Bundle`]) or as `backbone`
/// beside it ([`Layout::Launcher`]), which is unpacked into `directory` too;
/// anything else is refused. Files keep the archive's permissions, without
/// setuid, setgid or sticky bits. The texts are read, not written into
/// `directory`.
fn unpack_bundle(archive: &[u8], directory: &Path) -> Result<(Texts, Layout), Failure> {
    let refused =
        |why: String| Failure::Refused(format!("Agent Backbone's archive was refused: {why}."));
    let unreadable = |error: io::Error| refused(format!("it cannot be read: {error}"));
    let program_path = format!("{BUNDLE}/{BUNDLE_PROGRAM}");
    let launcher_path = format!("{BUNDLE}/{LAUNCHER}");
    let mut entries = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let (mut seen, mut program, mut beside_program, mut launcher) =
        (HashSet::new(), false, false, false);
    let (mut described, mut signed) = (false, false);
    let mut texts: [Option<Vec<u8>>; 2] = Default::default();
    for entry in entries.entries().map_err(unreadable)? {
        let mut entry = entry.map_err(unreadable)?;
        let path = entry.path_bytes().into_owned();
        let name = String::from_utf8_lossy(&path).into_owned();
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(refused(format!(
                "{name:?} is not a folder or a regular file"
            )));
        }
        let relative = match path.strip_suffix(b"/") {
            Some(folder) if kind.is_dir() => folder,
            _ => &path[..],
        };
        let parts: Vec<&[u8]> = relative.split(|&byte| byte == b'/').collect();
        let plain = parts
            .iter()
            .all(|part| !part.is_empty() && *part != b"." && *part != b".." && !part.contains(&0));
        let inside = parts[0] == BUNDLE.as_bytes() && (kind.is_dir() || parts.len() > 1);
        let text = TEXTS
            .iter()
            .position(|text| parts == [text.as_bytes()])
            .filter(|_| kind.is_file());
        let beside = parts == [b"backbone"] && kind.is_file();
        if !plain || !(inside || text.is_some() || beside) {
            return Err(refused(format!(
                "it holds {name:?}, which is not backbone, LICENSE, THIRD-PARTY-NOTICES or inside {BUNDLE}"
            )));
        }
        if !seen.insert(relative.to_vec()) {
            return Err(refused(format!("it holds {name:?} more than once")));
        }
        if let Some(index) = text {
            texts[index] = Some(read_text(&mut entry)?);
            continue;
        }
        let out = directory.join(OsStr::from_bytes(relative));
        // A path already there differs from an earlier entry only by case,
        // or is a file where a folder is needed.
        let conflict = |error: io::Error| {
            if matches!(
                error.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory
            ) {
                refused(format!("{name:?} conflicts with another of its entries"))
            } else {
                Failure::failed(error)
            }
        };
        // Folders and files that only this account can change, whatever
        // the umask or the archive says, as for the folders around them.
        let folder = |path: &Path| {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(path)
                .map_err(conflict)
        };
        if kind.is_dir() {
            folder(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            folder(parent)?;
        }
        let mode = entry.header().mode().map_err(unreadable)? & 0o755;
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&out)
            .map_err(conflict)?;
        copy(&mut entry, &mut file)?;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .and_then(|()| file.sync_all())
            .map_err(Failure::failed)?;
        // Named as macOS finds them by default, without regard to case.
        let named = |path: &str| relative.eq_ignore_ascii_case(path.as_bytes());
        program |= named(&program_path);
        launcher |= named(&launcher_path) && mode & 0o100 != 0;
        described |= named(&format!("{BUNDLE}/Contents/Info.plist"));
        signed |= named(&format!("{BUNDLE}/Contents/_CodeSignature/CodeResources"));
        beside_program |= beside;
    }
    let layout = match (program, beside_program, launcher) {
        (true, false, _) => Layout::Bundle,
        (false, true, true) if described && signed => Layout::Launcher,
        _ => {
            return Err(refused(format!(
                "it holds neither {program_path} alone nor backbone with an executable {launcher_path}, Info.plist and its signature"
            )));
        }
    };
    match texts {
        [Some(license), Some(notices)] => Ok(([license, notices], layout)),
        _ => Err(refused(
            "it does not hold both LICENSE and THIRD-PARTY-NOTICES".into(),
        )),
    }
}

/// Reads one of the [`TEXTS`] from an archive's entry.
fn read_text(entry: &mut impl Read) -> Result<Vec<u8>, Failure> {
    let mut text = Vec::new();
    entry.read_to_end(&mut text).map_err(|error| {
        Failure::Refused(format!(
            "Agent Backbone's archive was refused: it cannot be read: {error}."
        ))
    })?;
    Ok(text)
}

/// Puts each of the [`TEXTS`] in the share folder, with mode 0644, by a
/// rename over its earlier copy. Nothing else in the folder is touched: it
/// can hold the earlier Backbone's data.
fn write_texts(places: &Places, texts: &Texts) -> Result<(), Failure> {
    create_synced(places, &places.share)?;
    // Opened first, so a folder that cannot be synced changes nothing.
    let folder = File::open(&places.share).map_err(Failure::failed)?;
    for (name, bytes) in TEXTS.iter().zip(texts) {
        let mut file = tempfile::Builder::new()
            .prefix(".agent-interface-backbone.")
            .tempfile_in(&places.share)
            .map_err(Failure::failed)?;
        file.write_all(bytes)
            .and_then(|()| {
                file.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o644))
            })
            .and_then(|()| file.as_file().sync_all())
            .map_err(Failure::failed)?;
        file.persist(places.share.join(name))
            .map_err(|error| Failure::failed(error.error))?;
    }
    folder.sync_all().map_err(Failure::failed)
}

/// Copies an archive's entry to `out`: an entry that cannot be read is
/// refused, a file that cannot be written fails.
fn copy(entry: &mut impl Read, out: &mut File) -> Result<(), Failure> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = entry.read(&mut buffer).map_err(|error| {
            Failure::Refused(format!(
                "Agent Backbone's archive was refused: it cannot be read: {error}."
            ))
        })?;
        if read == 0 {
            return Ok(());
        }
        out.write_all(&buffer[..read]).map_err(Failure::failed)?;
    }
}

/// Replaces the marker by a rename in its directory, recording `version`
/// and the places of `layout`.
fn write_marker(places: &Places, version: &Version, layout: Layout) -> Result<(), Failure> {
    let mut marker = tempfile::Builder::new()
        .prefix(".agent-interface-backbone.")
        .tempfile_in(&places.bin)
        .map_err(Failure::failed)?;
    let mut contents = format!("{MARKER_HEADER}\nversion {version}\n").into_bytes();
    for line in places.marker_lines(layout) {
        contents.extend(line);
        contents.push(b'\n');
    }
    marker
        .write_all(&contents)
        .and_then(|()| marker.as_file().sync_all())
        .map_err(Failure::failed)?;
    marker
        .persist(places.marker())
        .map_err(|error| Failure::failed(error.error))?;
    // On disk before anything it owns is.
    File::open(&places.bin)
        .and_then(|directory| directory.sync_all())
        .map_err(Failure::failed)
}

#[cfg(test)]
mod tests;
