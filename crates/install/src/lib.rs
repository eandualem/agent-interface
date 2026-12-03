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
//!    too, it also checks the archive's digest and that it unpacks. It allows an earlier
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
pub const RELEASE_KEY: Option<&str> =
    Some("RWQI5yJEMnDieyjjynCH+HnNmcBujqcE05G39/vwSN8l6UvVFkEBR5UU");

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
/// also records the version placed, for whoever reads it; nothing does.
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
/// this build. The app binary calls this.
pub fn main(arguments: impl IntoIterator<Item = OsString>) -> ExitCode {
    run(arguments, RELEASE_KEY)
}

/// Runs the command `arguments` give, trusting `key`. Only [`main`] passes
/// the key of a shipped build; the installer tests' example passes theirs.
pub fn run(arguments: impl IntoIterator<Item = OsString>, key: Option<&str>) -> ExitCode {
    let result = parse(arguments).and_then(|command| execute(&command, key, &Places::from_env()?));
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

fn execute(command: &Command, key: Option<&str>, places: &Places) -> Result<String, Failure> {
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
            // An earlier Backbone may still be in place: the installer
            // verifies the release before removing it, and `install` refuses
            // while it is there.
            let manifest = verified(key, places, Layout::of(target), manifest, signature, true)?;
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
                unpacks(places, &archive, Layout::of(target), &release.version)?;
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
            let manifest = verified(key, places, layout, manifest, signature, false)?;
            let archive = read_archive(archive)?;
            let release = manifest.check(target, &archive).map_err(refused)?;
            match layout {
                Layout::Program => place(places, &archive, &release.version)?,
                Layout::Bundle | Layout::Launcher => {
                    place_bundle(places, &archive, &release.version)?
                }
            }
            Ok(format!("{}\n", release.version))
        }
    }
}

/// Whether `archive` passes the checks `install` makes as it unpacks it,
/// staged where `install` stages it and then removed, so a destination
/// that cannot take it is refused before anything is replaced: each folder
/// `install` writes must take a new file and open to be synced, and its
/// texts must not land on folders.
fn unpacks(
    places: &Places,
    archive: &[u8],
    layout: Layout,
    release: &Version,
) -> Result<(), Failure> {
    let mut folders = vec![&places.bin, &places.share];
    if layout != Layout::Program {
        folders.push(&places.applications);
    }
    for folder in folders {
        fs::create_dir_all(folder)
            .and_then(|()| File::open(folder))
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
            let mut program = tempfile::Builder::new()
                .prefix(".backbone.")
                .tempfile_in(&places.bin)
                .map_err(Failure::failed)?;
            unpack(archive, program.as_file_mut())?;
        }
        Layout::Bundle | Layout::Launcher => {
            fs::read_dir(&places.applications).map_err(Failure::failed)?;
            let staging = tempfile::Builder::new()
                .prefix(STAGING)
                .tempdir_in(&places.applications)
                .map_err(Failure::failed)?;
            if unpack_bundle(archive, staging.path())?.1 == Layout::Launcher {
                stage_program(places, &staging.path().join("backbone"), release)?;
                File::open(&places.programs).map_err(Failure::failed)?;
            }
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
/// With the bundle, an owned link that is missing or leads to a missing
/// program is no installed version: an interrupted run left it, and a
/// rerun completes it. The link may lead to either layout's program while
/// a launcher bundle replaces a bundle that held the program; once the
/// launcher layout's program is placed, its version is the installed one.
/// A program where that layout puts it is the installer's only under its
/// marker.
fn installed(places: &Places, layout: Layout) -> Result<Option<Version>, Failure> {
    // Checked first, so a folder that cannot be used is refused before an
    // earlier Backbone is removed for it.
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
            if !metadata.is_file() || marked(places)? != Some(Some(Layout::Program)) {
                return Err(Failure::Earlier);
            }
        }
        Layout::Bundle | Layout::Launcher => {
            let owned = marked(places)?;
            let bundle = exists(&places.bundle())?;
            if bundle.as_ref().is_some_and(|bundle| !bundle.is_dir()) {
                return Err(Failure::Earlier);
            }
            let placed = exists(&places.launcher_program())?;
            match owned {
                None if found.is_none() && bundle.is_none() && placed.is_none() => {
                    return Ok(None);
                }
                Some(Some(Layout::Launcher)) => {}
                Some(Some(Layout::Bundle)) if placed.is_none() => {}
                _ => return Err(Failure::Earlier),
            }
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
                && exists(target)?.is_some_and(|metadata| !metadata.is_file())
            {
                return Err(Failure::Earlier);
            }
            let target = match placed {
                Some(_) => places.launcher_program(),
                None => match target {
                    Some(target) => target,
                    None => return Ok(None),
                },
            };
            let Some(metadata) = exists(&target)? else {
                return Ok(None);
            };
            if !metadata.is_file() {
                return Err(Failure::Earlier);
            }
            return version(&target).map(Some);
        }
    }
    version(&program).map(Some)
}

/// The layout whose places the marker names, `Some(None)` when it names
/// none of them, or `None` when there is no marker. A marker that is not a
/// regular file names none.
fn marked(places: &Places) -> Result<Option<Option<Layout>>, Failure> {
    let path = places.marker();
    let Some(metadata) = exists(&path)? else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Ok(Some(None));
    }
    let marker = fs::read(&path).map_err(|error| unreadable(&path, &error))?;
    let lines: Vec<&[u8]> = marker
        .split(|&byte| byte == b'\n')
        .filter(|line| {
            [&b"link "[..], b"bundle ", b"program "]
                .iter()
                .any(|key| line.starts_with(key))
        })
        .collect();
    Ok(Some(
        [Layout::Program, Layout::Bundle, Layout::Launcher]
            .into_iter()
            .find(|&layout| lines == places.marker_lines(layout)),
    ))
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

/// The version `program --version` reports, as `backbone X.Y.Z`.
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
    let status = finish(&mut child, Duration::from_secs(10))
        .map_err(|error| unreadable(&error))?
        .ok_or_else(|| unreadable(&"it did not answer within 10 seconds"))?;
    let mut output = String::new();
    child
        .stdout
        .take()
        .expect("piped")
        .read_to_string(&mut output)
        .map_err(|error| unreadable(&error))?;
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
/// installed version. With `earlier`, an earlier Backbone in the way counts
/// as nothing installed.
fn verified(
    key: Option<&str>,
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
    backbone_release::verify_manifest(&manifest, &signature, &key, &floor).map_err(refused)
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

/// Unpacks `backbone` from `archive` beside its destination and renames it
/// into place.
///
/// The texts, then the marker, are written first, so an interruption
/// leaves either no program, or one this installer owns: the one it
/// replaced, which the marker already covered, or the new one.
fn place(places: &Places, archive: &[u8], version: &Version) -> Result<(), Failure> {
    fs::create_dir_all(&places.bin).map_err(Failure::failed)?;
    let mut program = tempfile::Builder::new()
        .prefix(".backbone.")
        .tempfile_in(&places.bin)
        .map_err(Failure::failed)?;
    let texts = unpack(archive, program.as_file_mut())?;
    let file = program.as_file();
    file.set_permissions(fs::Permissions::from_mode(0o755))
        .and_then(|()| file.sync_all())
        .map_err(Failure::failed)?;
    write_texts(places, &texts)?;
    let first = !places.program().exists();
    write_marker(places, version, Layout::Program)?;
    if let Err(error) = program.persist(places.program()) {
        if first {
            let _ = fs::remove_file(places.marker());
        }
        return Err(Failure::failed(error.error));
    }
    File::open(&places.bin)
        .and_then(|directory| directory.sync_all())
        .map_err(Failure::failed)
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
fn place_bundle(places: &Places, archive: &[u8], version: &Version) -> Result<(), Failure> {
    for directory in [&places.bin, &places.applications] {
        fs::create_dir_all(directory).map_err(Failure::failed)?;
    }
    separate(places)?;
    sweep(&places.applications)?;
    let staging = tempfile::Builder::new()
        .prefix(STAGING)
        .tempdir_in(&places.applications)
        .map_err(Failure::failed)?;
    let (texts, layout) = unpack_bundle(archive, staging.path())?;
    let program = match layout {
        Layout::Launcher => Some(stage_program(
            places,
            &staging.path().join("backbone"),
            version,
        )?),
        Layout::Program | Layout::Bundle => None,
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
        fs::rename(&bundle, &aside).map_err(Failure::failed)?;
    }
    if let Err(error) = fs::rename(staging.path().join(BUNDLE), &bundle) {
        if replaced {
            let _ = fs::rename(&aside, &bundle);
        }
        // The marker goes only with the program it owns.
        if first
            && (layout != Layout::Launcher || fs::remove_file(places.launcher_program()).is_ok())
        {
            let _ = fs::remove_file(places.marker());
        }
        return Err(Failure::failed(error));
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
    // Requested mode 0755, still subject to the umask; the check below
    // covers the owner and the group and other write bits, not ACLs.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(&places.programs)
        .map_err(Failure::failed)?;
    let mut program = tempfile::Builder::new()
        .prefix(".backbone.")
        .tempfile_in(&places.programs)
        .map_err(Failure::failed)?;
    // The folder must be this account's, without group or other write bits,
    // so the program is not replaced between its check and its rename.
    let folder = fs::metadata(&places.programs).map_err(Failure::failed)?;
    let own = program.as_file().metadata().map_err(Failure::failed)?.uid();
    if folder.uid() != own || folder.mode() & 0o022 != 0 {
        return Err(Failure::failed(format_args!(
            "other accounts can change {}; make it yours alone or set BACKBONE_DIR to another folder",
            places.programs.display()
        )));
    }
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
    let reported = version(&program)?;
    if reported != *release {
        return Err(Failure::Refused(format!(
            "Agent Backbone's archive was refused: its program reports {reported}, not {release}."
        )));
    }
    Ok(program)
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

/// Removes the folders that interrupted runs left in `applications`. A
/// link or file with the same prefix is not this installer's, and stays.
fn sweep(applications: &Path) -> Result<(), Failure> {
    for entry in fs::read_dir(applications).map_err(Failure::failed)? {
        let entry = entry.map_err(Failure::failed)?;
        if entry.file_name().as_bytes().starts_with(STAGING.as_bytes())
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
        if kind.is_dir() {
            fs::create_dir_all(&out).map_err(conflict)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(conflict)?;
        }
        let mode = entry.header().mode().map_err(unreadable)? & 0o777;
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
    fs::create_dir_all(&places.share).map_err(Failure::failed)?;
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
mod tests {
    use std::{io::Seek, os::unix::fs::symlink};

    use minisign::KeyPair;
    use sha2::{Digest, Sha256};
    use tar::EntryType;

    use super::*;

    const TARGET: &str = "aarch64-unknown-linux-gnu";
    const APPLE: &str = "aarch64-apple-darwin";

    /// A home with a release key, and the files of releases it signs.
    struct Fixture {
        root: tempfile::TempDir,
        keys: KeyPair,
        key: String,
        places: Places,
    }

    impl Fixture {
        fn new() -> Fixture {
            let root = tempfile::tempdir().unwrap();
            let places = Places::new(
                &root.path().join("home"),
                &root.path().join("config"),
                &root.path().join("data"),
            );
            let keys = KeyPair::generate_unencrypted_keypair().unwrap();
            let key = keys.pk.to_base64();
            Fixture {
                root,
                keys,
                key,
                places,
            }
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.root.path().join(name);
            fs::write(&path, bytes).unwrap();
            path
        }

        /// The files of a release of `version` whose archive holds
        /// `entries`, signed by the fixture's key.
        fn release(&self, version: &str, entries: &[(&str, &[u8])]) -> Command {
            self.release_for(TARGET, version, &archive(entries))
        }

        /// The files of a release of `version` for `target` with `archive`.
        fn release_for(&self, target: &str, version: &str, archive: &[u8]) -> Command {
            let digest: String = Sha256::digest(archive)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let manifest = format!(
                "backbone-release-manifest 1\nversion {version}\nartifact {target} backbone-{version}-{target}.tar.gz {digest}\n"
            );
            let signature = minisign::sign(None, &self.keys.sk, manifest.as_bytes(), None, None)
                .unwrap()
                .into_string();
            Command::Install {
                target: target.into(),
                manifest: self.file("manifest", manifest.as_bytes()),
                signature: self.file("manifest.minisig", signature.as_bytes()),
                archive: self.file("archive.tar.gz", archive),
            }
        }

        /// Installs a release of `version`.
        fn installed(&self, version: &str) {
            let program = program(version);
            let release = self.release(version, &good(&program));
            assert_eq!(self.run(&release), Ok(format!("{version}\n")));
        }

        fn run(&self, command: &Command) -> Result<String, Failure> {
            execute(command, Some(&self.key), &self.places)
        }

        /// The files of a release of `version` with the bundle.
        fn bundle_release(&self, version: &str) -> Command {
            let program = program(version);
            self.release_for(APPLE, version, &raw_archive(&bundle_entries(&program)))
        }

        /// The files of a release of `version` with the launcher layout,
        /// whose program is `program`.
        fn launcher_release(&self, version: &str, program: &[u8]) -> Command {
            self.release_for(APPLE, version, &raw_archive(&launcher_entries(program)))
        }

        /// Asserts that the launcher layout of `version` is in place,
        /// linked and marked.
        fn assert_launcher(&self, version: &str) {
            let places = &self.places;
            assert!(
                fs::read(places.launcher_program())
                    .unwrap()
                    .ends_with(format!("echo 'backbone {version}'\n").as_bytes())
            );
            assert_eq!(
                fs::metadata(places.launcher_program())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            assert_eq!(
                fs::read_link(places.program()).unwrap(),
                places.launcher_program()
            );
            assert_eq!(
                fs::read_to_string(places.marker()).unwrap(),
                format!(
                    "{MARKER_HEADER}\nversion {version}\nlink {}\nbundle {}\nprogram {}\n",
                    places.program().display(),
                    places.bundle().display(),
                    places.launcher_program().display()
                )
            );
            assert_eq!(self.bin(), [MARKER, "backbone"]);
            assert_eq!(self.applications(), [BUNDLE]);
            assert_eq!(
                names(&places.bundle().join("Contents/MacOS")),
                ["AgentBackbone"]
            );
            assert_eq!(
                installed(places, Layout::Bundle),
                Ok(Some(Version::parse(version).unwrap()))
            );
        }

        /// Installs a release of `version` with the bundle.
        fn install_bundle(&self, version: &str) {
            let release = self.bundle_release(version);
            assert_eq!(self.run(&release), Ok(format!("{version}\n")));
        }

        /// Asserts that the bundle of `version` is in place, linked and
        /// marked, with nothing else in `~/.local/bin`.
        fn assert_bundle(&self, version: &str) {
            let places = &self.places;
            assert_eq!(fs::read(places.bundle_program()).unwrap(), program(version));
            assert_eq!(
                fs::read_link(places.program()).unwrap(),
                places.bundle_program()
            );
            assert_eq!(
                fs::read_to_string(places.marker()).unwrap(),
                format!(
                    "{MARKER_HEADER}\nversion {version}\nlink {}\nbundle {}\n",
                    places.program().display(),
                    places.bundle().display()
                )
            );
            assert_eq!(self.bin(), [MARKER, "backbone"]);
            assert_eq!(
                installed(places, Layout::Bundle),
                Ok(Some(Version::parse(version).unwrap()))
            );
        }

        /// The names in `~/.local/bin`.
        fn bin(&self) -> Vec<String> {
            names(&self.places.bin)
        }

        /// The names in `~/Applications`.
        fn applications(&self) -> Vec<String> {
            names(&self.places.applications)
        }

        /// The names in the share folder.
        fn share(&self) -> Vec<String> {
            names(&self.places.share)
        }

        /// Asserts that the share folder holds the fixture's texts.
        fn assert_texts(&self) {
            for (name, bytes) in TEXTS.iter().zip([&b"MIT"[..], NOTICES]) {
                let path = self.places.share.join(name);
                assert_eq!(fs::read(&path).unwrap(), bytes, "{name}");
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o644,
                    "{name}"
                );
            }
        }
    }

    /// The fixture's third-party notices.
    const NOTICES: &[u8] = b"Third-party notices\n";

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// A program that reports `version`, as Backbone's does.
    fn program(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho 'backbone {version}'\n").into_bytes()
    }

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, bytes) in entries {
            let mut header = tar::Header::new_ustar();
            if let Some(link) = name.strip_prefix("link:") {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                builder.append_link(&mut header, link, "backbone").unwrap();
                continue;
            }
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            // Written as is: the builder refuses a path that leaves the archive.
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            builder.append(&header, *bytes).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    type Entry<'a> = (EntryType, &'a str, u32, &'a [u8]);

    const PROGRAM: &str = "Agent Backbone.app/Contents/MacOS/backbone";

    /// An archive of `(type, path, mode, bytes)` entries, the paths written
    /// as is; links lead to the program.
    fn raw_archive(entries: &[Entry<'_>]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for &(kind, name, mode, bytes) in entries {
            let mut header = tar::Header::new_ustar();
            header.set_entry_type(kind);
            header.set_size(bytes.len() as u64);
            header.set_mode(mode);
            if matches!(kind, EntryType::Symlink | EntryType::Link) {
                header.set_link_name(PROGRAM).unwrap();
            }
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            builder.append(&header, bytes).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    /// A bundle as macOS archives hold it. Its signature's folder has no
    /// entry of its own, and its signature file a setuid bit.
    fn bundle_entries(program: &[u8]) -> Vec<Entry<'_>> {
        use EntryType::{Directory, Regular};
        vec![
            (Directory, "Agent Backbone.app/", 0o755, b""),
            (Directory, "Agent Backbone.app/Contents/", 0o755, b""),
            (
                Regular,
                "Agent Backbone.app/Contents/Info.plist",
                0o644,
                b"<plist/>",
            ),
            (Directory, "Agent Backbone.app/Contents/MacOS", 0o755, b""),
            (Regular, PROGRAM, 0o755, program),
            (
                Regular,
                "Agent Backbone.app/Contents/_CodeSignature/CodeResources",
                0o4640,
                b"signed",
            ),
            (Regular, "LICENSE", 0o644, b"MIT"),
            (Regular, "THIRD-PARTY-NOTICES", 0o644, NOTICES),
        ]
    }

    /// A launcher bundle and its program beside it, as macOS archives hold
    /// them from Agent Backbone 0.2.1.
    fn launcher_entries(program: &[u8]) -> Vec<Entry<'_>> {
        use EntryType::{Directory, Regular};
        vec![
            (Directory, "Agent Backbone.app/", 0o755, b""),
            (Directory, "Agent Backbone.app/Contents/", 0o755, b""),
            (
                Regular,
                "Agent Backbone.app/Contents/Info.plist",
                0o644,
                b"<plist/>",
            ),
            (Directory, "Agent Backbone.app/Contents/MacOS/", 0o755, b""),
            (
                Regular,
                "Agent Backbone.app/Contents/MacOS/AgentBackbone",
                0o755,
                b"launcher",
            ),
            (
                Regular,
                "Agent Backbone.app/Contents/_CodeSignature/CodeResources",
                0o644,
                b"signed",
            ),
            (Regular, "backbone", 0o755, program),
            (Regular, "LICENSE", 0o644, b"MIT"),
            (Regular, "THIRD-PARTY-NOTICES", 0o644, NOTICES),
        ]
    }

    /// A program that reports `version` and, asked to install the login
    /// service, says so, and with the launcher and the link already in
    /// place, notes it in `service-installed` beside itself and exits with
    /// `status`. It lies in the fixture's `data/backbone/bin`.
    fn service_program(version: &str, status: u8) -> Vec<u8> {
        format!(
            "#!/bin/sh\nif [ \"$1 $2\" = 'service install' ]; then\n  echo 'service installed'\n  h=\"${{0%/*}}/../../../home\"\n  [ -x \"$h/Applications/{BUNDLE}/{LAUNCHER}\" ] && [ \"$(readlink \"$h/.local/bin/backbone\")\" = \"$0\" ] || exit 9\n  echo {version} >> \"${{0%/*}}/service-installed\"; exit {status}\nfi\necho 'backbone {version}'\n"
        )
        .into_bytes()
    }

    fn good(program: &[u8]) -> Vec<(&str, &[u8])> {
        vec![
            ("backbone", program),
            ("LICENSE", b"MIT"),
            ("THIRD-PARTY-NOTICES", NOTICES),
        ]
    }

    fn manifest_only(command: &Command) -> Command {
        let Command::Install {
            target,
            manifest,
            signature,
            ..
        } = command
        else {
            unreachable!()
        };
        Command::VerifyManifest {
            target: target.clone(),
            manifest: manifest.clone(),
            signature: signature.clone(),
            archive: None,
        }
    }

    /// `command`'s verification of its manifest and archive, without
    /// installing.
    fn verify_only(command: &Command) -> Command {
        let Command::Install { archive, .. } = command else {
            unreachable!()
        };
        let Command::VerifyManifest {
            target,
            manifest,
            signature,
            ..
        } = manifest_only(command)
        else {
            unreachable!()
        };
        Command::VerifyManifest {
            target,
            manifest,
            signature,
            archive: Some(archive.clone()),
        }
    }

    fn check(target: &str) -> Command {
        Command::Check {
            target: target.into(),
        }
    }

    fn parse_all(arguments: &[&str]) -> Result<Command, Failure> {
        parse(arguments.iter().map(OsString::from))
    }

    #[test]
    fn commands_are_parsed() {
        assert_eq!(
            parse_all(&["check", "--target", TARGET]),
            Ok(Command::Check {
                target: TARGET.into()
            })
        );
        assert_eq!(
            parse_all(&["verify-manifest", "--target", TARGET, "m", "s"]),
            Ok(Command::VerifyManifest {
                target: TARGET.into(),
                manifest: "m".into(),
                signature: "s".into(),
                archive: None,
            })
        );
        assert_eq!(
            parse_all(&["verify-manifest", "--target", TARGET, "m", "s", "a"]),
            Ok(Command::VerifyManifest {
                target: TARGET.into(),
                manifest: "m".into(),
                signature: "s".into(),
                archive: Some("a".into()),
            })
        );
        assert_eq!(
            parse_all(&["install", "m", "s", "a", "--target", TARGET]),
            Ok(Command::Install {
                target: TARGET.into(),
                manifest: "m".into(),
                signature: "s".into(),
                archive: "a".into(),
            })
        );
        for arguments in [
            &[][..],
            &["upgrade"],
            &["check"],
            &["check", "--target", TARGET, "extra"],
            &["verify-manifest", "m", "s"],
            &["verify-manifest", "--target", TARGET, "m"],
            &["verify-manifest", "--target", TARGET, "m", "s", "a", "b"],
            &["install", "--target", TARGET, "m", "s"],
            &["install", "--target", "", "m", "s", "a"],
            &["install", "--target", TARGET, "--force", "m", "s", "a"],
        ] {
            let failure = parse_all(arguments).unwrap_err();
            assert_eq!(failure.status(), status::USAGE, "{arguments:?}");
        }
    }

    #[test]
    fn the_built_in_key_is_unset_or_a_key() {
        let fixture = Fixture::new();
        match RELEASE_KEY {
            None => {
                let command = fixture.release("0.2.0", &good(&program("0.2.0")));
                for command in [check(TARGET), manifest_only(&command), command] {
                    let failure = execute(&command, RELEASE_KEY, &fixture.places).unwrap_err();
                    assert_eq!(failure, Failure::NotPublished);
                    assert!(failure.to_string().contains("not published yet"));
                }
                assert!(fixture.bin().is_empty());
            }
            Some(key) => assert!(TrustedKey::from_base64(key).is_ok()),
        }
    }

    #[test]
    fn a_release_is_put_in_place_by_a_rename() {
        let fixture = Fixture::new();
        let first = fixture.release("0.2.0", &good(&program("0.2.0")));
        assert_eq!(
            fixture.run(&manifest_only(&first)),
            Ok(format!("0.2.0\nbackbone-0.2.0-{TARGET}.tar.gz\n"))
        );
        assert_eq!(fixture.run(&first), Ok("0.2.0\n".into()));
        fixture.assert_texts();
        let installed = fixture.places.program();
        assert_eq!(fs::read(&installed).unwrap(), program("0.2.0"));
        assert_eq!(
            fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(fixture.bin(), [MARKER, "backbone"]);

        // The program open before the update keeps its bytes: the new one
        // replaced it by a rename, not by writing over it.
        let mut open = File::open(&installed).unwrap();
        fixture.installed("0.3.0");
        let mut before = Vec::new();
        open.rewind().unwrap();
        open.read_to_end(&mut before).unwrap();
        assert_eq!(before, program("0.2.0"));
        assert_eq!(fs::read(&installed).unwrap(), program("0.3.0"));
        assert_eq!(
            fs::read_to_string(fixture.places.marker()).unwrap(),
            format!("{MARKER_HEADER}\nversion 0.3.0\n")
        );
        assert_eq!(fixture.bin(), [MARKER, "backbone"]);
    }

    #[test]
    fn the_installed_version_is_the_program_s_own() {
        // As after `backbone upgrade` replaced the program in place.
        let fixture = Fixture::new();
        fixture.installed("0.2.0");
        fs::write(fixture.places.program(), program("0.4.0")).unwrap();
        assert_eq!(
            installed(&fixture.places, Layout::Program),
            Ok(Some(Version::new(0, 4, 0)))
        );
        let older = fixture.release("0.3.0", &good(&program("0.3.0")));
        let failure = fixture.run(&older).unwrap_err();
        assert!(
            failure.to_string().contains("older than 0.4.0"),
            "{failure}"
        );
        fixture.installed("0.5.0");

        fs::write(
            fixture.places.program(),
            b"#!/bin/sh\necho 'something else'\n",
        )
        .unwrap();
        for command in [check(TARGET), manifest_only(&older)] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(failure.status(), status::REFUSED);
            assert!(
                failure.to_string().contains("\"something else\""),
                "{failure}"
            );
        }
    }

    #[test]
    fn an_unsafe_archive_is_refused_and_leaves_nothing_behind() {
        let fixture = Fixture::new();
        let program = program("0.2.0");
        let program = &program[..];
        let with = |entry: (&'static str, &'static [u8])| {
            let mut entries = good(program);
            entries.push(entry);
            entries
        };
        let without = |name: &str| {
            let mut entries = good(program);
            entries.retain(|entry| entry.0 != name);
            entries
        };
        for entries in [
            without("LICENSE"),
            without("THIRD-PARTY-NOTICES"),
            with(("extra", b"")),
            with(("backbone", b"")),
            with(("LICENSE", b"MIT")),
            with(("THIRD-PARTY-NOTICES", NOTICES)),
            vec![
                ("bin/backbone", program),
                ("LICENSE", b"MIT"),
                ("THIRD-PARTY-NOTICES", NOTICES),
            ],
            vec![
                ("../backbone", program),
                ("LICENSE", b"MIT"),
                ("THIRD-PARTY-NOTICES", NOTICES),
            ],
            vec![
                ("link:LICENSE", b""),
                ("backbone", program),
                ("THIRD-PARTY-NOTICES", NOTICES),
            ],
        ] {
            let failure = fixture
                .run(&fixture.release("0.2.0", &entries))
                .unwrap_err();
            assert_eq!(failure.status(), status::REFUSED, "{entries:?}: {failure}");
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{entries:?}");
            assert_eq!(fixture.share(), Vec::<String>::new(), "{entries:?}");
        }
    }

    #[test]
    fn a_bad_or_missing_signature_asks_for_a_retry() {
        let fixture = Fixture::new();
        let release = |fixture: &Fixture| {
            let Command::Install {
                manifest,
                signature,
                ..
            } = fixture.release("0.2.0", &good(&program("0.2.0")))
            else {
                unreachable!()
            };
            (manifest, signature)
        };
        let changed =
            |manifest: &Path| fs::write(manifest, b"backbone-release-manifest 1\nversion 9.0.0\n");
        let truncated = |signature: &Path| fs::write(signature, b"untrusted comment");
        let missing = |path: &Path| fs::remove_file(path);
        for (spoil, manifest_spoiled) in [
            (&changed as &dyn Fn(&Path) -> io::Result<()>, true),
            (&missing, true),
            (&truncated, false),
            (&missing, false),
        ] {
            let (manifest, signature) = release(&fixture);
            spoil(if manifest_spoiled {
                &manifest
            } else {
                &signature
            })
            .unwrap();
            let command = Command::VerifyManifest {
                target: TARGET.into(),
                manifest,
                signature,
                archive: None,
            };
            assert_eq!(fixture.run(&command).unwrap_err().status(), status::RETRY);
        }
        // Signed by another key.
        let (manifest, signature) = release(&Fixture::new());
        let command = Command::VerifyManifest {
            target: TARGET.into(),
            manifest,
            signature,
            archive: None,
        };
        assert_eq!(fixture.run(&command).unwrap_err().status(), status::RETRY);
        assert!(fixture.bin().is_empty());
    }

    #[test]
    fn an_older_release_a_missing_target_and_a_wrong_digest_are_refused() {
        let fixture = Fixture::new();
        fixture.installed("0.3.0");
        let older = fixture.release("0.2.0", &good(&program("0.2.0")));
        let failure = fixture.run(&manifest_only(&older)).unwrap_err();
        assert_eq!(failure.status(), status::REFUSED);
        assert!(
            failure.to_string().contains("older than 0.3.0"),
            "{failure}"
        );

        let Command::Install {
            manifest,
            signature,
            archive,
            ..
        } = fixture.release("0.4.0", &good(&program("0.4.0")))
        else {
            unreachable!()
        };
        let other_target = Command::VerifyManifest {
            target: "x86_64-unknown-linux-gnu".into(),
            manifest: manifest.clone(),
            signature: signature.clone(),
            archive: None,
        };
        assert_eq!(
            fixture.run(&other_target).unwrap_err().status(),
            status::REFUSED
        );
        let mut bytes = fs::read(&archive).unwrap();
        bytes.push(0);
        fs::write(&archive, bytes).unwrap();
        let checked = Command::VerifyManifest {
            target: TARGET.into(),
            manifest: manifest.clone(),
            signature: signature.clone(),
            archive: Some(archive.clone()),
        };
        let failure = fixture.run(&checked).unwrap_err();
        assert_eq!(failure.status(), status::REFUSED);
        assert!(failure.to_string().contains("digest differs"), "{failure}");
        let wrong_digest = Command::Install {
            target: TARGET.into(),
            manifest,
            signature,
            archive,
        };
        let failure = fixture.run(&wrong_digest).unwrap_err();
        assert_eq!(failure.status(), status::REFUSED);
        assert!(failure.to_string().contains("digest differs"), "{failure}");
        assert_eq!(
            fs::read(fixture.places.program()).unwrap(),
            program("0.3.0")
        );
    }

    #[test]
    fn an_earlier_installation_is_left_in_place() {
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.places.bin).unwrap();
        fs::write(fixture.places.program(), b"someone else's").unwrap();
        let release = fixture.release("0.2.0", &good(&program("0.2.0")));
        // The release is verified, archive and all, while the earlier one
        // is still there, so the installer can check it before removing
        // that one; only installing waits for it to go.
        let offer = format!("0.2.0\nbackbone-0.2.0-{TARGET}.tar.gz\n");
        assert_eq!(fixture.run(&manifest_only(&release)), Ok(offer.clone()));
        assert_eq!(fixture.run(&verify_only(&release)), Ok(offer));
        // A signed archive `install` would refuse as it unpacks is refused
        // before then.
        let program = program("0.2.1");
        let unpackable = fixture.release(
            "0.2.1",
            &[("backbone", &program[..]), ("LICENSE", &b"MIT"[..])],
        );
        let failure = fixture.run(&verify_only(&unpackable)).unwrap_err();
        assert_eq!(failure.status(), status::REFUSED, "{failure}");
        for command in [check(TARGET), release] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(failure, Failure::Earlier);
            assert_eq!(failure.to_string(), EARLIER);
        }
        assert_eq!(
            fs::read(fixture.places.program()).unwrap(),
            b"someone else's"
        );
        assert_eq!(fixture.bin(), ["backbone"]);

        let fixture = Fixture::new();
        for service in &fixture.places.earlier_services {
            fs::create_dir_all(service.parent().unwrap()).unwrap();
            fs::write(service, b"").unwrap();
            assert_eq!(fixture.run(&check(TARGET)), Err(Failure::Earlier));
            fs::remove_file(service).unwrap();
        }
        assert_eq!(fixture.run(&check(TARGET)), Ok(String::new()));
    }

    #[test]
    fn a_marker_is_not_read_without_a_program() {
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.places.bin).unwrap();
        fs::write(fixture.places.marker(), MARKER_HEADER).unwrap();
        fs::set_permissions(fixture.places.marker(), fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(fixture.run(&check(TARGET)), Ok(String::new()));
    }

    #[test]
    fn a_bundle_is_put_in_place_and_linked() {
        let fixture = Fixture::new();
        assert_eq!(fixture.run(&check(APPLE)), Ok(String::new()));
        let first = fixture.bundle_release("0.2.0");
        assert_eq!(
            fixture.run(&manifest_only(&first)),
            Ok(format!("0.2.0\nbackbone-0.2.0-{APPLE}.tar.gz\n"))
        );
        assert_eq!(fixture.run(&first), Ok("0.2.0\n".into()));
        fixture.assert_bundle("0.2.0");
        assert_eq!(fixture.applications(), [BUNDLE]);
        // The texts go in the share folder, never in the signed bundle.
        fixture.assert_texts();
        let bundle = fixture.places.bundle();
        assert_eq!(names(&bundle), ["Contents"]);
        assert_eq!(
            names(&bundle.join("Contents")),
            ["Info.plist", "MacOS", "_CodeSignature"]
        );
        let mode = |path: &str| {
            fs::metadata(bundle.join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777
        };
        assert_eq!(mode("Contents/MacOS/backbone"), 0o755);
        assert_eq!(mode("Contents/Info.plist"), 0o644);
        assert_eq!(mode("Contents/_CodeSignature/CodeResources"), 0o640);

        // A file open in the bundle before the update keeps its bytes: the
        // new bundle replaced the old one by a rename, not by writing in it.
        let mut open = File::open(fixture.places.bundle_program()).unwrap();
        fixture.install_bundle("0.3.0");
        let mut before = Vec::new();
        open.read_to_end(&mut before).unwrap();
        assert_eq!(before, program("0.2.0"));
        fixture.assert_bundle("0.3.0");
        assert_eq!(fixture.applications(), [BUNDLE]);
    }

    #[test]
    fn the_bundle_s_version_is_read_through_the_link() {
        // As after `backbone upgrade` replaced the whole bundle in place.
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        let program_path = fixture.places.bundle_program();
        fs::remove_dir_all(fixture.places.bundle()).unwrap();
        fs::create_dir_all(program_path.parent().unwrap()).unwrap();
        fs::write(&program_path, program("0.4.0")).unwrap();
        fs::set_permissions(&program_path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            installed(&fixture.places, Layout::Bundle),
            Ok(Some(Version::new(0, 4, 0)))
        );
        let failure = fixture.run(&fixture.bundle_release("0.3.0")).unwrap_err();
        assert!(
            failure.to_string().contains("older than 0.4.0"),
            "{failure}"
        );
        fixture.install_bundle("0.5.0");
        fixture.assert_bundle("0.5.0");
    }

    #[test]
    fn an_unsafe_bundle_is_refused_and_leaves_nothing_behind() {
        use EntryType::{Directory, Regular};
        let fixture = Fixture::new();
        let program = program("0.2.0");
        let good = bundle_entries(&program);
        let with = |entry: Entry<'static>| {
            let mut entries = good.clone();
            entries.push(entry);
            entries
        };
        let without = |path: &str| {
            let mut entries = good.clone();
            entries.retain(|entry| entry.1 != path);
            entries
        };
        let mut program_folder = without(PROGRAM);
        program_folder.push((
            Directory,
            "Agent Backbone.app/Contents/MacOS/backbone/",
            0o755,
            b"",
        ));
        // A PAX path record naming a path with a NUL byte in it.
        let body = b" path=Agent Backbone.app/Contents/a\0b\n";
        let record = [(body.len() + 2).to_string().as_bytes(), body].concat();
        let mut nul = good.clone();
        nul.push((EntryType::XHeader, "PaxHeader", 0o644, &record));
        nul.push((Regular, "Agent Backbone.app/Contents/c", 0o644, b""));
        for entries in [
            with((
                EntryType::Symlink,
                "Agent Backbone.app/Contents/link",
                0o755,
                b"",
            )),
            with((
                EntryType::Link,
                "Agent Backbone.app/Contents/hard",
                0o755,
                b"",
            )),
            with((
                EntryType::Fifo,
                "Agent Backbone.app/Contents/fifo",
                0o644,
                b"",
            )),
            with((Regular, "/Agent Backbone.app/Contents/extra", 0o644, b"")),
            with((Regular, "Agent Backbone.app/../extra", 0o644, b"")),
            with((Regular, "Agent Backbone.app/./extra", 0o644, b"")),
            with((Regular, "Agent Backbone.app//extra", 0o644, b"")),
            with((Regular, "Agent Backbone.app/extra/", 0o644, b"")),
            with((Regular, "extra", 0o644, b"")),
            with((Regular, "._LICENSE", 0o644, b"")),
            with((Directory, "Contents/", 0o755, b"")),
            with((
                Regular,
                "Agent Backbone.app/Contents/Info.plist",
                0o644,
                b"",
            )),
            with((Regular, "LICENSE", 0o644, b"MIT")),
            with((Regular, "THIRD-PARTY-NOTICES", 0o644, NOTICES)),
            with((Directory, "THIRD-PARTY-NOTICES/a/", 0o755, b"")),
            {
                let mut entries = without("THIRD-PARTY-NOTICES");
                entries.push((Directory, "THIRD-PARTY-NOTICES/", 0o755, b""));
                entries
            },
            with((
                Regular,
                "Agent Backbone.app/Contents/Info.plist/extra",
                0o644,
                b"",
            )),
            with((
                Regular,
                "Agent Backbone.app/Contents/Info.plist/a/extra",
                0o644,
                b"",
            )),
            vec![
                (Regular, "Agent Backbone.app", 0o755, &program),
                (Regular, "LICENSE", 0o644, b"MIT"),
            ],
            vec![
                (Regular, "backbone", 0o755, &program),
                (Regular, "LICENSE", 0o644, b"MIT"),
            ],
            without(PROGRAM),
            without("LICENSE"),
            without("THIRD-PARTY-NOTICES"),
            program_folder,
            nul,
        ] {
            let release = fixture.release_for(APPLE, "0.2.0", &raw_archive(&entries));
            let failure = fixture.run(&release).unwrap_err();
            assert_eq!(failure.status(), status::REFUSED, "{entries:?}: {failure}");
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{entries:?}");
            assert_eq!(fixture.applications(), Vec::<String>::new(), "{entries:?}");
            assert_eq!(fixture.share(), Vec::<String>::new(), "{entries:?}");
        }
    }

    #[test]
    fn the_texts_replace_their_earlier_copies_and_nothing_else() {
        let fixture = Fixture::new();
        let share = &fixture.places.share;
        // The earlier Backbone kept its data in this folder.
        fs::create_dir_all(share).unwrap();
        fs::write(share.join("backbone.db"), b"data").unwrap();
        for name in TEXTS {
            fs::write(share.join(name), b"old").unwrap();
        }
        fixture.installed("0.2.0");
        fixture.assert_texts();
        for name in TEXTS {
            fs::write(share.join(name), b"old").unwrap();
        }
        fixture.installed("0.3.0");
        fixture.assert_texts();
        assert_eq!(fs::read(share.join("backbone.db")).unwrap(), b"data");
        assert_eq!(
            fixture.share(),
            ["LICENSE", "THIRD-PARTY-NOTICES", "backbone.db"]
        );
    }

    #[test]
    fn a_text_that_cannot_be_written_places_nothing() {
        for target in [TARGET, APPLE] {
            let fixture = Fixture::new();
            // A folder where LICENSE goes: the rename over it fails.
            let folder = fixture.places.share.join("LICENSE");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("kept"), b"kept").unwrap();
            let release = match target {
                TARGET => fixture.release("0.2.0", &good(&program("0.2.0"))),
                _ => fixture.bundle_release("0.2.0"),
            };
            let failure = fixture.run(&release).unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{target}: {failure}");
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{target}");
            assert_eq!(fixture.applications(), Vec::<String>::new(), "{target}");
            assert_eq!(fixture.share(), ["LICENSE"], "{target}");
            assert_eq!(names(&folder), ["kept"], "{target}");
        }
    }

    #[test]
    fn a_share_folder_that_cannot_be_synced_keeps_its_texts() {
        for target in [TARGET, APPLE] {
            let fixture = Fixture::new();
            let share = &fixture.places.share;
            fs::create_dir_all(share).unwrap();
            for name in TEXTS {
                fs::write(share.join(name), b"old").unwrap();
            }
            // Writable and searchable, but it cannot be opened to sync it.
            fs::set_permissions(share, fs::Permissions::from_mode(0o300)).unwrap();
            let readable = File::open(share).is_ok();
            let release = match target {
                TARGET => fixture.release("0.2.0", &good(&program("0.2.0"))),
                _ => fixture.bundle_release("0.2.0"),
            };
            let result = fixture.run(&release);
            fs::set_permissions(share, fs::Permissions::from_mode(0o755)).unwrap();
            if readable {
                // Run as root, which opens it anyway.
                continue;
            }
            let failure = result.unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{target}: {failure}");
            for name in TEXTS {
                assert_eq!(fs::read(share.join(name)).unwrap(), b"old", "{target}");
            }
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{target}");
        }
    }

    #[test]
    fn the_share_folder_follows_xdg_data_home() {
        let places = |data: Option<&str>| {
            Places::from_variables(|name| match name {
                "HOME" => Some("/home/a".into()),
                "XDG_DATA_HOME" => data.map(OsString::from),
                _ => None,
            })
            .unwrap()
            .share
        };
        assert_eq!(
            places(None),
            Path::new("/home/a/.local/share/agent-backbone")
        );
        assert_eq!(places(Some("/data")), Path::new("/data/agent-backbone"));
        // A relative value is ignored, as the XDG specification says.
        assert_eq!(
            places(Some("data")),
            Path::new("/home/a/.local/share/agent-backbone")
        );
    }

    #[test]
    fn an_interrupted_bundle_install_is_completed_by_a_rerun() {
        // Marked, before the first bundle was renamed into place.
        let fixture = Fixture::new();
        fs::create_dir_all(&fixture.places.bin).unwrap();
        write_marker(&fixture.places, &Version::new(0, 2, 0), Layout::Bundle).unwrap();
        assert_eq!(installed(&fixture.places, Layout::Bundle), Ok(None));
        fixture.install_bundle("0.2.0");
        fixture.assert_bundle("0.2.0");

        // Between the renames that replace a bundle: the old one is aside
        // in the unpacking folder, and the link leads nowhere.
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        let staging = fixture.places.applications.join(".agent-backbone.left");
        fs::create_dir(&staging).unwrap();
        fs::rename(fixture.places.bundle(), staging.join("previous")).unwrap();
        assert_eq!(installed(&fixture.places, Layout::Bundle), Ok(None));
        fixture.install_bundle("0.3.0");
        fixture.assert_bundle("0.3.0");
        assert_eq!(fixture.applications(), [BUNDLE]);

        // After the bundle was put in place, before the link was.
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        fs::remove_file(fixture.places.program()).unwrap();
        assert_eq!(installed(&fixture.places, Layout::Bundle), Ok(None));
        fixture.install_bundle("0.2.0");
        fixture.assert_bundle("0.2.0");
    }

    #[test]
    fn only_the_installer_s_own_folders_are_swept() {
        let fixture = Fixture::new();
        let applications = &fixture.places.applications;
        let elsewhere = fixture.root.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("kept")).unwrap();
        fs::create_dir_all(applications.join("Other.app/Contents")).unwrap();
        fs::create_dir_all(applications.join(".agent-backbone")).unwrap();
        fs::create_dir_all(applications.join(".agent-backbone.left/previous")).unwrap();
        fs::write(applications.join(".agent-backbone.file"), b"").unwrap();
        symlink(&elsewhere, applications.join(".agent-backbone.link")).unwrap();

        // Nothing is swept while an earlier Backbone is in the way.
        fs::create_dir_all(&fixture.places.bin).unwrap();
        fs::write(fixture.places.program(), b"someone else's").unwrap();
        let before = fixture.applications();
        let release = fixture.bundle_release("0.2.0");
        assert_eq!(fixture.run(&release), Err(Failure::Earlier));
        assert_eq!(fixture.applications(), before);

        fs::remove_file(fixture.places.program()).unwrap();
        fixture.install_bundle("0.2.0");
        assert_eq!(
            fixture.applications(),
            [
                ".agent-backbone",
                ".agent-backbone.file",
                ".agent-backbone.link",
                BUNDLE,
                "Other.app"
            ]
        );
        assert_eq!(names(&elsewhere), ["kept"]);
        assert_eq!(names(&applications.join("Other.app")), ["Contents"]);
    }

    #[test]
    fn an_earlier_bundle_or_link_is_left_in_place() {
        type Setup = fn(&Fixture);
        fn marked(fixture: &Fixture, layout: Layout) {
            fs::create_dir_all(&fixture.places.bin).unwrap();
            write_marker(&fixture.places, &Version::new(0, 2, 0), layout).unwrap();
        }
        fn bundle(fixture: &Fixture) {
            fs::create_dir_all(fixture.places.bundle_program().parent().unwrap()).unwrap();
            fs::write(fixture.places.bundle_program(), program("0.2.0")).unwrap();
        }
        fn link(fixture: &Fixture, to: &Path) {
            fs::create_dir_all(&fixture.places.bin).unwrap();
            symlink(to, fixture.places.program()).unwrap();
        }
        let cases: [(&str, Setup); 11] = [
            ("a program, no marker", |fixture| {
                fs::create_dir_all(&fixture.places.bin).unwrap();
                fs::write(fixture.places.program(), program("0.2.0")).unwrap();
            }),
            ("a bundle, no marker", bundle),
            ("a link to the bundle, no marker", |fixture| {
                bundle(fixture);
                link(fixture, &fixture.places.bundle_program());
            }),
            ("a program", |fixture| {
                marked(fixture, Layout::Bundle);
                fs::write(fixture.places.program(), program("0.2.0")).unwrap();
            }),
            ("a folder", |fixture| {
                marked(fixture, Layout::Bundle);
                fs::create_dir(fixture.places.program()).unwrap();
            }),
            ("a link elsewhere", |fixture| {
                marked(fixture, Layout::Bundle);
                bundle(fixture);
                link(fixture, &fixture.root.path().join("backbone"));
            }),
            ("a relative link to the bundle", |fixture| {
                marked(fixture, Layout::Bundle);
                bundle(fixture);
                link(
                    fixture,
                    Path::new("../../Applications/Agent Backbone.app/Contents/MacOS/backbone"),
                );
            }),
            ("a bundle that is a file", |fixture| {
                marked(fixture, Layout::Bundle);
                fs::create_dir_all(&fixture.places.applications).unwrap();
                fs::write(fixture.places.bundle(), b"").unwrap();
            }),
            ("a bundle that is a link", |fixture| {
                marked(fixture, Layout::Bundle);
                fs::create_dir_all(&fixture.places.applications).unwrap();
                symlink(fixture.root.path(), fixture.places.bundle()).unwrap();
            }),
            ("the program layout's marker", |fixture| {
                marked(fixture, Layout::Program);
            }),
            ("a marker naming other places", |fixture| {
                fs::create_dir_all(&fixture.places.bin).unwrap();
                let marker = format!(
                    "{MARKER_HEADER}\nversion 0.2.0\nlink /elsewhere/backbone\nbundle /elsewhere/{BUNDLE}\n"
                );
                fs::write(fixture.places.marker(), marker).unwrap();
            }),
        ];
        for (case, setup) in cases {
            let fixture = Fixture::new();
            setup(&fixture);
            let before = (fixture.bin(), fixture.applications());
            let release = fixture.bundle_release("0.2.0");
            // Verifying is allowed; only checking and installing are not.
            assert!(fixture.run(&verify_only(&release)).is_ok(), "{case}");
            for command in [check(APPLE), release] {
                assert_eq!(fixture.run(&command), Err(Failure::Earlier), "{case}");
            }
            assert_eq!((fixture.bin(), fixture.applications()), before, "{case}");
        }

        // The bundle's marker is not the program layout's.
        let fixture = Fixture::new();
        marked(&fixture, Layout::Bundle);
        fs::write(fixture.places.program(), program("0.2.0")).unwrap();
        assert_eq!(fixture.run(&check(TARGET)), Err(Failure::Earlier));

        // Owned, with no installed version; a rerun completes each.
        let cases: [(&str, Setup); 3] = [
            ("a marker", |_| {}),
            ("a marker and a bundle", bundle),
            ("a marker and a link to a missing program", |fixture| {
                link(fixture, &fixture.places.bundle_program());
            }),
        ];
        for (case, setup) in cases {
            let fixture = Fixture::new();
            marked(&fixture, Layout::Bundle);
            setup(&fixture);
            assert_eq!(fixture.run(&check(APPLE)), Ok(String::new()), "{case}");
            fixture.install_bundle("0.2.0");
            fixture.assert_bundle("0.2.0");
        }
    }

    #[test]
    fn a_launcher_bundle_is_put_in_place_with_its_program_beside_it() {
        let fixture = Fixture::new();
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        fixture.assert_launcher("0.2.1");
        fixture.assert_texts();
        // No login service yet: first run installs it.
        assert_eq!(names(&fixture.places.programs), ["backbone"]);

        // As after `backbone upgrade` replaced only the program.
        fs::write(
            fixture.places.launcher_program(),
            service_program("0.3.0", 0),
        )
        .unwrap();
        let older = fixture.launcher_release("0.2.2", &service_program("0.2.2", 0));
        let failure = fixture.run(&older).unwrap_err();
        assert!(
            failure.to_string().contains("older than 0.3.0"),
            "{failure}"
        );
        let release = fixture.launcher_release("0.3.1", &service_program("0.3.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.3.1\n".into()));
        fixture.assert_launcher("0.3.1");
    }

    #[test]
    fn a_launcher_bundle_replaces_a_bundle_that_held_the_program() {
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        let service = &fixture.places.service;
        fs::create_dir_all(service.parent().unwrap()).unwrap();
        fs::write(service, b"<plist/>").unwrap();

        // The service runs the program that was inside the bundle, so the
        // new program installs it again; until it has, a rerun does too.
        let failing = fixture.launcher_release("0.2.1", &service_program("0.2.1", 1));
        let failure = fixture.run(&failing).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(
            failure.to_string().contains("backbone service install"),
            "{failure}"
        );
        fixture.assert_launcher("0.2.1");
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        fixture.assert_launcher("0.2.1");
        assert_eq!(
            fs::read_to_string(fixture.places.programs.join("service-installed")).unwrap(),
            "0.2.1\n0.2.1\n"
        );
    }

    #[test]
    fn an_interrupted_launcher_install_is_completed_by_a_rerun() {
        // Marked and the program placed; the old bundle is aside and the
        // link still leads into it.
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        write_marker(&fixture.places, &Version::new(0, 2, 1), Layout::Launcher).unwrap();
        fs::create_dir_all(&fixture.places.programs).unwrap();
        fs::write(
            fixture.places.launcher_program(),
            service_program("0.2.1", 0),
        )
        .unwrap();
        fs::set_permissions(
            fixture.places.launcher_program(),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::remove_dir_all(fixture.places.bundle()).unwrap();
        assert_eq!(
            installed(&fixture.places, Layout::Bundle),
            Ok(Some(Version::new(0, 2, 1)))
        );
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        fixture.assert_launcher("0.2.1");

        // The placed program, not the old one the link still leads to, is
        // the installed version, so an older release stays refused.
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        write_marker(&fixture.places, &Version::new(0, 3, 0), Layout::Launcher).unwrap();
        fs::create_dir_all(&fixture.places.programs).unwrap();
        fs::write(
            fixture.places.launcher_program(),
            service_program("0.3.0", 0),
        )
        .unwrap();
        fs::set_permissions(
            fixture.places.launcher_program(),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let older = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        let failure = fixture.run(&older).unwrap_err();
        assert!(
            failure.to_string().contains("older than 0.3.0"),
            "{failure}"
        );

        // A link to anything else is not the installer's.
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        write_marker(&fixture.places, &Version::new(0, 2, 1), Layout::Launcher).unwrap();
        fs::remove_file(fixture.places.program()).unwrap();
        symlink(fixture.root.path(), fixture.places.program()).unwrap();
        assert_eq!(fixture.run(&check(APPLE)), Err(Failure::Earlier));
    }

    #[test]
    fn a_bundle_archive_needs_exactly_one_program() {
        let fixture = Fixture::new();
        let program = program("0.2.1");
        let mut both = launcher_entries(&program);
        both.push((EntryType::Regular, PROGRAM, 0o755, &program));
        let mut no_bundle = launcher_entries(&program);
        no_bundle.retain(|entry| !entry.1.starts_with(BUNDLE));
        let mut folder = launcher_entries(&program);
        folder.retain(|entry| entry.1 != "backbone");
        folder.push((EntryType::Directory, "backbone/", 0o755, b""));
        let launcher = "Agent Backbone.app/Contents/MacOS/AgentBackbone";
        let mut no_launcher = launcher_entries(&program);
        no_launcher.retain(|entry| entry.1 != launcher);
        let mut inert = no_launcher.clone();
        inert.push((EntryType::Regular, launcher, 0o655, b"launcher"));
        let mut old_and_beside = bundle_entries(&program);
        old_and_beside.push((EntryType::Regular, "backbone", 0o755, &program));
        let mut old_in_other_case = launcher_entries(&program);
        old_in_other_case.push((
            EntryType::Regular,
            "Agent Backbone.app/Contents/MacOS/Backbone",
            0o755,
            &program,
        ));
        let mut undescribed = launcher_entries(&program);
        undescribed.retain(|entry| !entry.1.ends_with("Info.plist"));
        let mut unsigned = launcher_entries(&program);
        unsigned.retain(|entry| !entry.1.ends_with("CodeResources"));
        for entries in [
            both,
            no_bundle,
            folder,
            no_launcher,
            inert,
            old_and_beside,
            old_in_other_case,
            undescribed,
            unsigned,
        ] {
            let release = fixture.release_for(APPLE, "0.2.1", &raw_archive(&entries));
            let failure = fixture.run(&release).unwrap_err();
            assert_eq!(failure.status(), status::REFUSED, "{entries:?}: {failure}");
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{entries:?}");
            assert_eq!(fixture.applications(), Vec::<String>::new(), "{entries:?}");
            assert_eq!(fixture.share(), Vec::<String>::new(), "{entries:?}");
        }
    }

    #[test]
    fn the_program_folder_follows_backbone_s_own() {
        let programs = |variables: &[(&str, &str)]| {
            Places::from_variables(|name| {
                variables
                    .iter()
                    .chain(&[("HOME", "/home/a")])
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            })
            .unwrap()
            .programs
        };
        assert_eq!(
            programs(&[]),
            Path::new("/home/a/.local/share/backbone/bin")
        );
        assert_eq!(
            programs(&[("XDG_DATA_HOME", "/data")]),
            Path::new("/data/backbone/bin")
        );
        assert_eq!(
            programs(&[("XDG_DATA_HOME", "/data"), ("BACKBONE_DIR", "/bb")]),
            Path::new("/bb/bin")
        );
        // A relative value is ignored.
        assert_eq!(
            programs(&[("BACKBONE_DIR", "bb")]),
            Path::new("/home/a/.local/share/backbone/bin")
        );
    }

    #[test]
    fn a_program_the_installer_did_not_place_is_left_in_place() {
        let foreign = |fixture: &Fixture| {
            fs::create_dir_all(&fixture.places.programs).unwrap();
            fs::write(fixture.places.launcher_program(), b"someone else's").unwrap();
        };
        // On a fresh computer, and beside a bundle that held the program.
        let fixture = Fixture::new();
        foreign(&fixture);
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Err(Failure::Earlier));
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        foreign(&fixture);
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Err(Failure::Earlier));
        assert_eq!(
            fs::read(fixture.places.launcher_program()).unwrap(),
            b"someone else's"
        );
        assert_eq!(
            fs::read(fixture.places.bundle_program()).unwrap(),
            program("0.2.0")
        );

        // A link to a link is not followed.
        let fixture = Fixture::new();
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        let elsewhere = fixture.root.path().join("elsewhere");
        fs::write(&elsewhere, service_program("0.9.0", 0)).unwrap();
        fs::remove_file(fixture.places.launcher_program()).unwrap();
        symlink(&elsewhere, fixture.places.launcher_program()).unwrap();
        assert_eq!(fixture.run(&check(APPLE)), Err(Failure::Earlier));
    }

    #[test]
    fn a_program_folder_on_the_link_or_in_the_bundle_is_refused() {
        for programs in [
            ".local/bin",
            ".local/bin/backbone/bin",
            ".LOCAL/Bin",
            ".local/share/../bin",
            "missing/../.local/bin",
            "alias/bin",
            "Applications/Agent Backbone.app/bin",
            "Applications/agent backbone.app/Contents/bin",
            "line\nbreak/bin",
            "Applications/.agent-backbone.data/bin",
            ".local/bin/.agent-interface-backbone/bin",
        ] {
            let mut fixture = Fixture::new();
            let home = fixture.root.path().join("home");
            fs::create_dir_all(home.join(".local/share")).unwrap();
            // A link to ~/.local.
            symlink(home.join(".local"), home.join("alias")).unwrap();
            fixture.places.programs = home.join(programs);
            let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
            // Said by the first check, before anything is downloaded.
            let failure = fixture.run(&check(APPLE)).unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{programs}: {failure}");
            let failure = fixture.run(&release).unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{programs}: {failure}");
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{programs}");
            assert_eq!(fixture.applications(), Vec::<String>::new(), "{programs}");
            assert_eq!(fixture.share(), Vec::<String>::new(), "{programs}");
        }
    }

    #[test]
    fn a_program_folder_moved_since_the_install_is_not_the_installer_s() {
        let mut fixture = Fixture::new();
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        fixture.places.programs = fixture.root.path().join("elsewhere/bin");
        assert_eq!(fixture.run(&check(APPLE)), Err(Failure::Earlier));
    }

    #[test]
    fn a_program_that_does_not_report_the_release_changes_nothing() {
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.2", 0));
        for command in [verify_only(&release), release] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(failure.status(), status::REFUSED, "{failure}");
            assert!(failure.to_string().contains("reports 0.2.2"), "{failure}");
        }
        fixture.assert_bundle("0.2.0");
        assert_eq!(names(&fixture.places.programs), Vec::<String>::new());
    }

    #[test]
    fn a_link_into_a_folder_is_not_the_installer_s() {
        let fixture = Fixture::new();
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        // The old layout's program path is now a folder, and the link leads there.
        fs::create_dir_all(fixture.places.bundle_program()).unwrap();
        fs::remove_file(fixture.places.program()).unwrap();
        symlink(fixture.places.bundle_program(), fixture.places.program()).unwrap();
        assert_eq!(fixture.run(&check(APPLE)), Err(Failure::Earlier));
    }

    #[test]
    fn a_program_folder_others_can_write_is_refused() {
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        fs::create_dir_all(&fixture.places.programs).unwrap();
        fs::set_permissions(&fixture.places.programs, fs::Permissions::from_mode(0o777)).unwrap();
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        for command in [verify_only(&release), release] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{failure}");
            assert!(failure.to_string().contains("other accounts"), "{failure}");
        }
        fixture.assert_bundle("0.2.0");
    }

    #[test]
    fn a_folder_that_cannot_take_it_is_refused_before_replacing() {
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
        // A file where a folder goes fails whatever the account, root too.
        for folder in [&fixture.places.programs, &fixture.places.share] {
            let kept = folder.with_extension("kept");
            if folder.exists() {
                fs::rename(folder, &kept).unwrap();
            }
            fs::create_dir_all(folder.parent().unwrap()).unwrap();
            fs::write(folder, b"").unwrap();
            let failure = fixture.run(&verify_only(&release)).unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{failure}");
            fs::remove_file(folder).unwrap();
            if kept.exists() {
                fs::rename(&kept, folder).unwrap();
            }
        }
        let license = fixture.places.share.join("LICENSE");
        let text = fs::read(&license).unwrap();
        fs::remove_file(&license).unwrap();
        fs::create_dir(&license).unwrap();
        let failure = fixture.run(&verify_only(&release)).unwrap_err();
        assert!(failure.to_string().contains("is a folder"), "{failure}");
        fs::remove_dir(&license).unwrap();
        fs::write(&license, text).unwrap();
        let marker = fixture.places.marker();
        let text = fs::read(&marker).unwrap();
        fs::remove_file(&marker).unwrap();
        fs::create_dir(&marker).unwrap();
        let failure = fixture.run(&verify_only(&release)).unwrap_err();
        assert!(failure.to_string().contains("is a folder"), "{failure}");
        fs::remove_dir(&marker).unwrap();
        fs::write(&marker, text).unwrap();
        fixture.assert_bundle("0.2.0");
        // Verifying stages it there, then leaves nothing behind.
        let applications = names(&fixture.places.applications);
        assert!(fixture.run(&verify_only(&release)).is_ok());
        assert_eq!(names(&fixture.places.programs), Vec::<String>::new());
        assert_eq!(names(&fixture.places.applications), applications);
        fixture.assert_bundle("0.2.0");
    }

    #[test]
    fn a_folder_that_cannot_be_used_is_refused_before_an_earlier_service() {
        let mut fixture = Fixture::new();
        let service = &fixture.places.earlier_services[0];
        fs::create_dir_all(service.parent().unwrap()).unwrap();
        fs::write(service, b"").unwrap();
        assert_eq!(fixture.run(&check(APPLE)), Err(Failure::Earlier));
        fixture.places.programs = fixture.places.bin.clone();
        let failure = fixture.run(&check(APPLE)).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(failure.to_string().contains("BACKBONE_DIR"), "{failure}");
    }
}
