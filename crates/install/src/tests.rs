use std::{io::Seek, os::unix::fs::symlink};

use minisign::KeyPair;
use sha2::{Digest, Sha256};
use tar::EntryType;

use super::*;

/// The lowest Agent Interface Core these tests pass to the commands. The app
/// passes roster's `MINIMUM_CORE`; these tests check the comparison
/// with a minimum they are given, so this crate stays independent of
/// roster.
const TEST_MINIMUM: Version = Version::new(0, 2, 0);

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
            &root.path().join("data/agent-interface-core"),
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
            "agent-interface-core-release-manifest 1\nversion {version}\nartifact {target} agent-interface-core-{version}-{target}.tar.gz {digest}\n"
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

    /// Installs a Linux release of `version`.
    fn installed(&self, version: &str) {
        let program = program(version);
        let release = self.release(version, &good(&program));
        assert_eq!(self.run(&release), Ok(format!("{version}\n")));
    }

    /// Runs `command`. A child another test starts holds a copy of this
    /// fixture's lock on `~/Applications` from its fork until its exec, so a
    /// refusal for a running installation is tried again for a moment; only
    /// the tests start programs from several threads.
    fn run_noted(&self, command: &Command) -> Result<Done, Failure> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.run_once(command) {
                Err(failure)
                    if failure.to_string().contains("another installation")
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                ran => return ran,
            }
        }
    }

    /// [`Self::run_noted`], where nothing is to be said beside the output.
    fn run(&self, command: &Command) -> Result<String, Failure> {
        let done = self.run_noted(command)?;
        assert_eq!(done.note, None);
        Ok(done.output)
    }

    fn run_once(&self, command: &Command) -> Result<Done, Failure> {
        execute(command, Some(&self.key), &TEST_MINIMUM, &self.places)
    }

    /// The files of a macOS release of `version` with the launcher layout,
    /// whose program is `program`.
    fn launcher_release(&self, version: &str, program: &[u8]) -> Command {
        self.release_for(APPLE, version, &raw_archive(&launcher_entries(program)))
    }

    /// Installs a macOS release of `version`.
    fn install_launcher(&self, version: &str) {
        let program = program(version);
        let release = self.launcher_release(version, &program);
        assert_eq!(self.run(&release), Ok(format!("{version}\n")));
    }

    /// Asserts that the launcher layout of `version` is in place,
    /// linked and marked.
    fn assert_launcher(&self, version: &str) {
        let places = &self.places;
        assert!(
            fs::read(places.launcher_program())
                .unwrap()
                .ends_with(format!("echo 'agent-interface {version}'\n").as_bytes())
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
                "{MARKER_HEADER}\nversion {version}\nlink {}\nbundle {}\nprogram {}\nshare {}\n",
                places.program().display(),
                places.bundle().display(),
                places.launcher_program().display(),
                places.resolved_share().unwrap().display()
            )
        );
        assert_eq!(self.bin(), [MARKER, PROGRAM]);
        assert_eq!(self.applications(), [BUNDLE]);
        assert_eq!(
            names(&places.bundle().join("Contents/MacOS")),
            ["AgentInterfaceCore"]
        );
        assert_eq!(
            installed(places, Layout::Launcher),
            Ok(Some(Version::parse(version).unwrap()))
        );
    }

    /// Puts the entry of Core's login service on macOS in place.
    fn define_login_service(&self) {
        let agents = self.places.home.join("Library/LaunchAgents");
        make_dir(&agents).unwrap();
        fs::write(agents.join("dev.agent-interface-core.plist"), b"<plist/>").unwrap();
    }

    /// The names in `~/.local/bin`.
    fn bin(&self) -> Vec<String> {
        names(&self.places.bin)
    }

    /// The names in `~/Applications`.
    fn applications(&self) -> Vec<String> {
        names(&self.places.applications)
    }

    /// The names in Core's data folder (`Places::share`).
    fn share(&self) -> Vec<String> {
        names(&self.places.share)
    }

    /// Asserts that Core's data folder holds the fixture's texts.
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

/// Makes `path` and any missing folder above it as the installer does, mode
/// 0755, so a test passes under any umask.
fn make_dir(path: impl AsRef<Path>) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
}

/// A program that reports `version`, as `agent-interface --version` does.
fn program(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho 'agent-interface {version}'\n").into_bytes()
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
            builder.append_link(&mut header, link, PROGRAM).unwrap();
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

/// A launcher bundle and its program beside it, as macOS archives hold them.
fn launcher_entries(program: &[u8]) -> Vec<Entry<'_>> {
    use EntryType::{Directory, Regular};
    vec![
        (Directory, "Agent Interface Core.app/", 0o755, b""),
        (Directory, "Agent Interface Core.app/Contents/", 0o755, b""),
        (
            Regular,
            "Agent Interface Core.app/Contents/Info.plist",
            0o644,
            b"<plist/>",
        ),
        (
            Directory,
            "Agent Interface Core.app/Contents/MacOS/",
            0o755,
            b"",
        ),
        (
            Regular,
            "Agent Interface Core.app/Contents/MacOS/AgentInterfaceCore",
            0o755,
            b"launcher",
        ),
        (
            Regular,
            "Agent Interface Core.app/Contents/_CodeSignature/CodeResources",
            0o4640,
            b"signed",
        ),
        (Regular, PROGRAM, 0o755, program),
        (Regular, "LICENSE", 0o644, b"MIT"),
        (Regular, "THIRD-PARTY-NOTICES", 0o644, NOTICES),
    ]
}

/// A program that reports `version` and that the login service runs and, asked
/// to install that, says so, and with the launcher and the link already in
/// place, notes it in `service-installed` beside itself and exits with
/// `status`. It lies in the fixture's `data/agent-interface-core/bin`.
fn service_program(version: &str, status: u8) -> Vec<u8> {
    format!(
        "#!/bin/sh\n[ \"$1 $2\" != 'service status' ] || {{ echo 'service: running'; exit; }}\nif [ \"$1 $2\" = 'service install' ]; then\n  echo 'service installed'\n  h=\"${{0%/*}}/../../../home\"\n  [ -x \"$h/Applications/{BUNDLE}/{LAUNCHER}\" ] && [ \"$(readlink \"$h/.local/bin/{PROGRAM}\")\" = \"$0\" ] || exit 9\n  echo {version} >> \"${{0%/*}}/service-installed\"\n  [ {status} = 0 ] || echo 'agent-interface: launchd said no' >&2\n  exit {status}\nfi\necho 'agent-interface {version}'\n"
    )
    .into_bytes()
}

fn good(program: &[u8]) -> Vec<(&str, &[u8])> {
    vec![
        (PROGRAM, program),
        ("LICENSE", b"MIT"),
        ("THIRD-PARTY-NOTICES", NOTICES),
    ]
}

fn verify_command(command: &Command, with_archive: bool) -> Command {
    let Command::Install {
        target,
        manifest,
        signature,
        archive,
    } = command
    else {
        unreachable!()
    };
    Command::VerifyManifest {
        target: target.clone(),
        manifest: manifest.clone(),
        signature: signature.clone(),
        archive: with_archive.then(|| archive.clone()),
    }
}

fn manifest_only(command: &Command) -> Command {
    verify_command(command, false)
}

/// `command`'s verification of its manifest and archive, without
/// installing.
fn verify_only(command: &Command) -> Command {
    verify_command(command, true)
}

fn check(target: &str) -> Command {
    Command::Check {
        target: target.into(),
    }
}

#[test]
fn a_release_is_put_in_place_by_a_rename() {
    let fixture = Fixture::new();
    let first = fixture.release("0.2.0", &good(&program("0.2.0")));
    assert_eq!(
        fixture.run(&manifest_only(&first)),
        Ok(format!(
            "0.2.0\nagent-interface-core-0.2.0-{TARGET}.tar.gz\n"
        ))
    );
    assert_eq!(fixture.run(&first), Ok("0.2.0\n".into()));
    fixture.assert_texts();
    let installed = fixture.places.program();
    assert_eq!(fs::read(&installed).unwrap(), program("0.2.0"));
    assert_eq!(
        fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(fixture.bin(), [MARKER, PROGRAM]);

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
        format!(
            "{MARKER_HEADER}\nversion 0.3.0\nshare {}\n",
            fixture.places.resolved_share().unwrap().display()
        )
    );
    assert_eq!(fixture.bin(), [MARKER, PROGRAM]);
}

#[test]
fn an_unowned_installation_is_left_in_place() {
    let fixture = Fixture::new();
    make_dir(&fixture.places.bin).unwrap();
    fs::write(fixture.places.program(), b"unowned").unwrap();
    let release = fixture.release("0.2.0", &good(&program("0.2.0")));
    for command in [
        check(TARGET),
        manifest_only(&release),
        verify_only(&release),
        release,
    ] {
        assert_eq!(fixture.run(&command), Err(Failure::Existing));
    }
    assert_eq!(fs::read(fixture.places.program()).unwrap(), b"unowned");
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
        with((PROGRAM, b"")),
        with(("LICENSE", b"MIT")),
        with(("THIRD-PARTY-NOTICES", NOTICES)),
        vec![
            ("bin/agent-interface", program),
            ("LICENSE", b"MIT"),
            ("THIRD-PARTY-NOTICES", NOTICES),
        ],
        vec![
            ("../agent-interface", program),
            ("LICENSE", b"MIT"),
            ("THIRD-PARTY-NOTICES", NOTICES),
        ],
        vec![
            ("link:LICENSE", b""),
            (PROGRAM, program),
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
    let changed = |manifest: &Path| {
        fs::write(
            manifest,
            b"agent-interface-core-release-manifest 1\nversion 9.0.0\n",
        )
    };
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
fn the_built_in_key_is_unset_or_a_key() {
    let fixture = Fixture::new();
    match RELEASE_KEY {
        None => {
            let command = fixture.release("0.2.0", &good(&program("0.2.0")));
            for command in [check(TARGET), manifest_only(&command), command] {
                let failure =
                    execute(&command, RELEASE_KEY, &TEST_MINIMUM, &fixture.places).unwrap_err();
                assert_eq!(failure, Failure::NotPublished);
                assert!(failure.to_string().contains("not published yet"));
            }
            assert!(fixture.bin().is_empty());
        }
        Some(key) => assert!(TrustedKey::from_base64(key).is_ok()),
    }
    // A build without a key changes nothing, with either layout.
    for target in [TARGET, APPLE] {
        let fixture = Fixture::new();
        let prog = program("0.2.0");
        let release = match target {
            TARGET => fixture.release("0.2.0", &good(&prog)),
            _ => fixture.launcher_release("0.2.0", &prog),
        };
        for command in [
            check(target),
            manifest_only(&release),
            verify_only(&release),
            release,
        ] {
            let failure = execute(&command, None, &TEST_MINIMUM, &fixture.places).unwrap_err();
            assert_eq!(
                failure.status(),
                status::NOT_PUBLISHED,
                "{target}: {failure}"
            );
        }
        assert!(!fixture.places.bin.exists(), "{target}");
        assert!(!fixture.places.applications.exists(), "{target}");
    }
}

#[test]
fn a_release_older_than_the_app_s_minimum_is_refused() {
    // The app's own rule: full semantic precedence, so a pre-release of the
    // minimum is older than it.
    let pre = Version {
        pre: semver::Prerelease::new("rc.1").unwrap(),
        ..TEST_MINIMUM
    };
    for version in ["0.1.9".to_owned(), pre.to_string()] {
        for target in [TARGET, APPLE] {
            let fixture = Fixture::new();
            let prog = program(&version);
            let release = match target {
                TARGET => fixture.release(&version, &good(&prog)),
                _ => fixture.launcher_release(&version, &prog),
            };
            for command in [manifest_only(&release), verify_only(&release), release] {
                let failure = fixture.run(&command).unwrap_err();
                assert_eq!(failure.status(), status::REFUSED, "{failure}");
                assert!(
                    failure
                        .to_string()
                        .contains(&format!("needs {TEST_MINIMUM} or newer")),
                    "{failure}"
                );
            }
            assert_eq!(fixture.bin(), Vec::<String>::new(), "{version} {target}");
            assert_eq!(fixture.share(), Vec::<String>::new(), "{version} {target}");
        }
    }
    let fixture = Fixture::new();
    fixture.installed(&TEST_MINIMUM.to_string());
}

#[test]
fn a_launcher_bundle_is_put_in_place_linked_and_reinstalls_service() {
    let fixture = Fixture::new();
    assert_eq!(fixture.run(&check(APPLE)), Ok(String::new()));
    let first = fixture.launcher_release("0.2.0", &program("0.2.0"));
    assert_eq!(
        fixture.run(&manifest_only(&first)),
        Ok(format!(
            "0.2.0\nagent-interface-core-0.2.0-{APPLE}.tar.gz\n"
        ))
    );
    assert_eq!(fixture.run(&first), Ok("0.2.0\n".into()));
    fixture.assert_launcher("0.2.0");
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
    assert_eq!(mode("Contents/MacOS/AgentInterfaceCore"), 0o755);
    assert_eq!(mode("Contents/Info.plist"), 0o644);
    assert_eq!(mode("Contents/_CodeSignature/CodeResources"), 0o640);

    // An open binary keeps its bytes across an update.
    let mut open = File::open(fixture.places.launcher_program()).unwrap();
    fixture.define_login_service();

    // Core is installed, whatever becomes of its service.
    let failing = fixture.launcher_release("0.2.1", &service_program("0.2.1", 1));
    assert_eq!(
        fixture.run_noted(&failing),
        Ok(noted(
            "0.2.1\n",
            "launchd said no. Run `agent-interface service install` next."
        ))
    );
    fixture.assert_launcher("0.2.1");
    let mut before = Vec::new();
    open.read_to_end(&mut before).unwrap();
    assert_eq!(before, program("0.2.0"));

    let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
    assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
    fixture.assert_launcher("0.2.1");
    assert_eq!(
        fs::read_to_string(fixture.places.programs.join("service-installed")).unwrap(),
        "0.2.1\n0.2.1\n"
    );
}

/// An installation that ends well with `output`, beside which the person reads
/// `why` Core's service needs a look.
fn noted(output: &str, why: &str) -> Done {
    Done {
        output: output.to_owned(),
        note: Some(format!(
            "The new version of Agent Interface Core is installed, but its service needs a look: {why}"
        )),
    }
}

/// On Linux only a running service is restarted, through the program now in
/// place; one that fails, here without a word, leaves the new version installed.
#[test]
fn an_update_restarts_only_a_running_service() {
    let program = |version: &str, state: &str, status: u8| {
        format!(
            "#!/bin/sh\nif [ \"$*\" = 'service restart --if-running' ]; then\n  [ '{state}' = running ] || exit 0\n  echo restarted; echo {version} >> \"${{0%/*}}/../../restarts\"; exit {status}\nfi\necho 'agent-interface {version}'\n"
        )
        .into_bytes()
    };
    let fixture = Fixture::new();
    let restarts = || fs::read_to_string(fixture.places.home.join("restarts")).unwrap_or_default();
    fixture.installed("0.2.0");
    for state in ["not installed", "installed", "unknown"] {
        let release = fixture.release("0.2.1", &good(&program("0.2.1", state, 0)));
        assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
        assert_eq!(restarts(), "", "{state}");
    }
    let release = fixture.release("0.2.2", &good(&program("0.2.2", "running", 0)));
    assert_eq!(fixture.run(&release), Ok("0.2.2\n".into()));
    assert_eq!(restarts(), "0.2.2\n");

    let release = fixture.release("0.2.3", &good(&program("0.2.3", "running", 1)));
    assert_eq!(
        fixture.run_noted(&release),
        Ok(noted("0.2.3\n", "Core said nothing (exit status: 1)."))
    );
    assert_eq!(
        installed(&fixture.places, Layout::Program),
        Ok(Some(Version::parse("0.2.3").unwrap()))
    );
}

/// Why Core doesn't restart a service that runs in a terminal.
const IN_A_TERMINAL: &str = "the service runs in a terminal (process 4321): stop it there first";

/// Updates 0.2.0 to 0.2.1 in the layout of `target`, where Core says that the
/// login service is `login_service` while a service is `started` in another way,
/// or none is. Gives what the installer says and the version that serves then.
///
/// The program answers `service restart --if-running` as Core has described it;
/// it was not tried against Core.
fn update_beside(
    target: &str,
    login_service: &str,
    started: Option<&str>,
) -> (Result<Done, Failure>, String) {
    let fixture = Fixture::new();
    // The version that serves, while one does.
    let serves = fixture.places.home.join("serves");
    let program = |version: &str| {
        let serves = serves.display();
        let restart = match started {
            Some("detached") => format!("echo {version} > '{serves}'; exit 0"),
            Some("in a terminal") => format!("echo '{IN_A_TERMINAL}' >&2; exit 1"),
            // Over two lines, with a control character and more below.
            _ => "printf 'agent-interface: it did\\n  not \\001answer\\n\\nmore\\n' >&2; exit 7"
                .to_owned(),
        };
        format!(
            "#!/bin/sh\ncase \"$*\" in\n'service status') echo 'service: {login_service}'; exit 0;;\n'service restart --if-running') [ -s '{serves}' ] || {{ echo 'No service runs.'; exit 0; }}\n  {restart};;\n'service install') [ ! -s '{serves}' ] || exit 1\n  echo {version} > '{serves}'; exit 0;;\nesac\necho 'agent-interface {version}'\n"
        )
        .into_bytes()
    };
    let release = |version: &str| match target {
        TARGET => fixture.release(version, &good(&program(version))),
        _ => fixture.launcher_release(version, &program(version)),
    };
    assert_eq!(fixture.run(&release("0.2.0")), Ok("0.2.0\n".into()));
    if started.is_some() {
        fs::write(&serves, "0.2.0\n").unwrap();
    }
    if target == APPLE && login_service == "installed" {
        fixture.define_login_service();
    }
    let done = fixture.run_noted(&release("0.2.1"));
    (done, fs::read_to_string(&serves).unwrap_or_default())
}

/// How the login service stands where it doesn't run. `unsupported` is a
/// machine without a systemd user manager.
const LOGIN_SERVICES: [(&str, &str); 5] = [
    (TARGET, "not installed"),
    (TARGET, "installed"),
    (TARGET, "unsupported"),
    (APPLE, "not installed"),
    (APPLE, "installed"),
];

/// A service started with `up --detach` runs the program it was started with
/// until something starts it again: an update has to, or the app goes on
/// finding the old version.
#[test]
fn an_update_reaches_a_service_started_by_hand() {
    for (target, login) in LOGIN_SERVICES {
        assert_eq!(
            update_beside(target, login, Some("detached")),
            (Ok(Done::from("0.2.1\n".to_owned())), "0.2.1\n".to_owned()),
            "{target}, {login}"
        );
    }
}

/// Core's own words say what to do, as where to stop one in a terminal, on one
/// line. No command is named that Core has just refused.
#[test]
fn an_update_says_why_core_did_not_restart_its_service() {
    for (target, login) in LOGIN_SERVICES {
        for (started, why) in [
            ("in a terminal", format!("{IN_A_TERMINAL}.")),
            ("another way", "it did not answer.".to_owned()),
        ] {
            assert_eq!(
                update_beside(target, login, Some(started)),
                (Ok(noted("0.2.1\n", &why)), "0.2.0\n".to_owned()),
                "{target}, {login}, {started}"
            );
        }
    }
}

/// Also where a login service is defined: somebody stopped it.
#[test]
fn an_update_starts_nothing_where_no_service_runs() {
    for (target, login) in LOGIN_SERVICES {
        assert_eq!(
            update_beside(target, login, None),
            (Ok(Done::from("0.2.1\n".to_owned())), String::new()),
            "{target}, {login}"
        );
    }
}

#[test]
fn an_unsafe_bundle_is_refused_and_leaves_nothing_behind() {
    use EntryType::{Directory, Regular};
    let fixture = Fixture::new();
    let program = program("0.2.0");
    let good = launcher_entries(&program);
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
    // A PAX path record naming a path with a NUL byte in it.
    let body = b" path=Agent Interface Core.app/Contents/a\0b\n";
    let record = [(body.len() + 2).to_string().as_bytes(), body].concat();
    let mut nul = good.clone();
    nul.push((EntryType::XHeader, "PaxHeader", 0o644, &record));
    nul.push((Regular, "Agent Interface Core.app/Contents/c", 0o644, b""));
    for entries in [
        with((
            EntryType::Symlink,
            "Agent Interface Core.app/Contents/link",
            0o755,
            b"",
        )),
        with((
            EntryType::Link,
            "Agent Interface Core.app/Contents/hard",
            0o755,
            b"",
        )),
        with((
            EntryType::Fifo,
            "Agent Interface Core.app/Contents/fifo",
            0o644,
            b"",
        )),
        with((
            Regular,
            "/Agent Interface Core.app/Contents/extra",
            0o644,
            b"",
        )),
        with((Regular, "Agent Interface Core.app/../extra", 0o644, b"")),
        with((Regular, "Agent Interface Core.app/./extra", 0o644, b"")),
        with((Regular, "Agent Interface Core.app//extra", 0o644, b"")),
        with((Regular, "Agent Interface Core.app/extra/", 0o644, b"")),
        with((Regular, "extra", 0o644, b"")),
        with((Regular, "._LICENSE", 0o644, b"")),
        with((Directory, "Contents/", 0o755, b"")),
        with((
            Regular,
            "Agent Interface Core.app/Contents/Info.plist",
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
            "Agent Interface Core.app/Contents/Info.plist/extra",
            0o644,
            b"",
        )),
        with((
            Regular,
            "Agent Interface Core.app/Contents/Info.plist/a/extra",
            0o644,
            b"",
        )),
        vec![
            (Regular, "Agent Interface Core.app", 0o755, &program),
            (Regular, "LICENSE", 0o644, b"MIT"),
        ],
        vec![
            (Regular, PROGRAM, 0o755, &program),
            (Regular, "LICENSE", 0o644, b"MIT"),
        ],
        without(PROGRAM),
        without("Agent Interface Core.app/Contents/MacOS/AgentInterfaceCore"),
        without("Agent Interface Core.app/Contents/Info.plist"),
        without("Agent Interface Core.app/Contents/_CodeSignature/CodeResources"),
        without("LICENSE"),
        without("THIRD-PARTY-NOTICES"),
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

/// A program that reports `version` and leaves `ran` behind if it runs.
fn sentinel(ran: &Path, version: &str) -> Vec<u8> {
    format!(
        "#!/bin/sh\ntouch '{}'\necho 'agent-interface {version}'\n",
        ran.display()
    )
    .into_bytes()
}

#[test]
fn a_folder_others_can_write_is_refused_before_a_program_runs_there() {
    // A group may write to ~/.local/bin on Linux, where each account has a
    // group of its own by default, but not to ~/Applications on macOS.
    // 0557 also shows the order: refused as others can write to it, before
    // a folder is made in it, which its owner could not do.
    for (target, mode, accepted) in [
        (TARGET, 0o777, false),
        (TARGET, 0o557, false),
        (TARGET, 0o775, true),
        (APPLE, 0o777, false),
        (APPLE, 0o557, false),
        (APPLE, 0o775, false),
    ] {
        let fixture = Fixture::new();
        let folder = match target {
            TARGET => &fixture.places.bin,
            _ => &fixture.places.applications,
        };
        make_dir(folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        let ran = fixture.root.path().join("ran");
        let program = sentinel(&ran, "0.2.0");
        let release = match target {
            TARGET => fixture.release("0.2.0", &good(&program)),
            _ => fixture.launcher_release("0.2.0", &program),
        };
        if accepted {
            assert_eq!(
                fixture.run(&release),
                Ok("0.2.0\n".into()),
                "{target} {mode:o}"
            );
            assert_eq!(fixture.bin(), [MARKER, PROGRAM]);
            continue;
        }
        for command in [verify_only(&release), release] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(
                failure.status(),
                status::FAILED,
                "{target} {mode:o}: {failure}"
            );
            assert!(
                failure.to_string().contains("other accounts can change"),
                "{failure}"
            );
        }
        assert!(!ran.exists(), "{target} {mode:o}");
        assert_eq!(fixture.bin(), Vec::<String>::new(), "{target} {mode:o}");
        assert_eq!(
            fixture.applications(),
            Vec::<String>::new(),
            "{target} {mode:o}"
        );
    }
}

#[test]
fn a_folder_that_cannot_be_synced_keeps_the_installed_version() {
    // Writable but not readable: a file can be renamed into it, but the
    // folder cannot be opened to sync it.
    let fixture = Fixture::new();
    fixture.installed("0.2.0");
    let marker = fs::read(fixture.places.marker()).unwrap();
    fs::set_permissions(&fixture.places.bin, fs::Permissions::from_mode(0o300)).unwrap();
    let failure = fixture
        .run(&fixture.release("0.3.0", &good(&program("0.3.0"))))
        .unwrap_err();
    fs::set_permissions(&fixture.places.bin, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(failure.status(), status::FAILED, "{failure}");
    assert_eq!(fs::read(fixture.places.marker()).unwrap(), marker);
    assert_eq!(
        fs::read(fixture.places.program()).unwrap(),
        program("0.2.0")
    );
    assert_eq!(fixture.bin(), [MARKER, PROGRAM]);
}

#[test]
fn a_program_others_can_change_is_not_run() {
    for target in [|p: &Places| p.program(), |p: &Places| p.marker()] {
        let fixture = Fixture::new();
        let ran = fixture.root.path().join("ran");
        fixture.installed("0.2.0");
        fs::write(fixture.places.program(), sentinel(&ran, "0.2.0")).unwrap();
        let placed = target(&fixture.places);
        let mode = fs::metadata(&placed).unwrap().mode() & 0o777;
        for writers in [0o020, 0o002] {
            fs::set_permissions(&placed, fs::Permissions::from_mode(mode | writers)).unwrap();
            let release = fixture.release("0.3.0", &good(&program("0.3.0")));
            for command in [
                check(TARGET),
                manifest_only(&release),
                verify_only(&release),
                release,
            ] {
                let failure = fixture.run(&command).unwrap_err();
                assert_eq!(failure.status(), status::FAILED, "{writers:o}: {failure}");
                assert!(
                    failure
                        .to_string()
                        .contains(&format!("other accounts can change {}", placed.display())),
                    "{writers:o}: {failure}"
                );
            }
        }
        assert!(!ran.exists());
    }
}

#[test]
fn an_applications_folder_replaced_during_the_install_changes_nothing() {
    for (verify, answers) in [(true, true), (false, true), (true, false), (false, false)] {
        let fixture = Fixture::new();
        fixture.install_launcher("0.2.0");
        let applications = &fixture.places.applications;
        make_dir(applications.join(".agent-interface-core.left/previous")).unwrap();
        let marker = fs::read(fixture.places.marker()).unwrap();
        // Run while staged, the new program moves ~/Applications aside and
        // makes another with a folder of its own under the staging name,
        // then answers or fails.
        let moving = format!(
            "#!/bin/sh\na='{}'\ns=$(ls -d \"$a\"/.agent-interface-core.* | grep -v '\\.left$' | head -n 1)\n[ -d \"$a.moved\" ] || {{ mv \"$a\" \"$a.moved\" && mkdir -p \"$a/${{s##*/}}\" && touch \"$a/${{s##*/}}/kept\"; }}\n{}\n",
            applications.display(),
            if answers {
                "echo 'agent-interface 0.3.0'"
            } else {
                "exit 1"
            }
        );
        let release = fixture.launcher_release("0.3.0", moving.as_bytes());
        let command = if verify {
            verify_only(&release)
        } else {
            release
        };
        let case = format!("verify {verify}, answers {answers}");
        let failure = fixture.run(&command).unwrap_err();
        if answers {
            assert_eq!(failure.status(), status::FAILED, "{case}: {failure}");
            assert!(
                failure.to_string().contains("moved or replaced"),
                "{case}: {failure}"
            );
        } else {
            assert_eq!(failure.status(), status::REFUSED, "{case}: {failure}");
        }
        // The unpacking folder stays in the folder moved, for a later sweep.
        let moved = applications.with_extension("moved");
        let left = names(&moved);
        assert_eq!(left.len(), 3, "{case}: {left:?}");
        let ours = left
            .iter()
            .find(|name| name.starts_with(STAGING) && *name != ".agent-interface-core.left")
            .unwrap();
        assert!(
            moved.join(".agent-interface-core.left/previous").is_dir(),
            "{case}"
        );
        assert!(moved.join(BUNDLE).join(LAUNCHER).is_file(), "{case}");
        // The folder now there is not touched by its path: what it holds
        // under the same name stays, and no bundle went into it.
        assert_eq!(fixture.applications(), [ours.as_str()], "{case}");
        assert_eq!(names(&applications.join(ours)), ["kept"], "{case}");
        assert_eq!(fs::read(fixture.places.marker()).unwrap(), marker, "{case}");
        assert_eq!(
            fs::read_link(fixture.places.program()).unwrap(),
            fixture.places.launcher_program(),
            "{case}"
        );
    }
}

#[test]
fn a_linked_applications_folder_is_refused() {
    let fixture = Fixture::new();
    let elsewhere = fixture.root.path().join("elsewhere");
    make_dir(elsewhere.join(".agent-interface-core.kept")).unwrap();
    make_dir(fixture.places.applications.parent().unwrap()).unwrap();
    symlink(&elsewhere, &fixture.places.applications).unwrap();
    let release = fixture.launcher_release("0.2.0", &program("0.2.0"));
    for command in [verify_only(&release), release] {
        let failure = fixture.run(&command).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(failure.to_string().contains("is a link"), "{failure}");
    }
    assert_eq!(names(&elsewhere), [".agent-interface-core.kept"]);
    assert_eq!(fixture.bin(), Vec::<String>::new());

    // A file, or a link that leads nowhere, is refused the same way.
    type Setup = fn(&Path);
    let cases: [(&str, Setup); 2] = [
        ("a file", |path| fs::write(path, b"").unwrap()),
        ("a link to nothing", |path| {
            symlink(path.with_extension("missing"), path).unwrap();
        }),
    ];
    for (case, setup) in cases {
        let fixture = Fixture::new();
        make_dir(fixture.places.applications.parent().unwrap()).unwrap();
        setup(&fixture.places.applications);
        let release = fixture.launcher_release("0.2.0", &program("0.2.0"));
        for command in [
            check(APPLE),
            manifest_only(&release),
            verify_only(&release),
            release,
        ] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(failure.status(), status::FAILED, "{case}: {failure}");
            assert!(
                failure.to_string().contains("is a link or not a folder"),
                "{case}: {failure}"
            );
        }
        assert_eq!(fixture.bin(), Vec::<String>::new(), "{case}");
    }

    // Checking does not run the program behind the link either, so the
    // installer stops before it downloads anything.
    let fixture = Fixture::new();
    let elsewhere = fixture.root.path().join("elsewhere");
    let ran = fixture.root.path().join("ran");
    make_dir(&fixture.places.programs).unwrap();
    fs::write(fixture.places.launcher_program(), sentinel(&ran, "0.2.0")).unwrap();
    fs::set_permissions(
        fixture.places.launcher_program(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    make_dir(&fixture.places.bin).unwrap();
    write_marker(&fixture.places, &Version::new(0, 2, 0), Layout::Launcher).unwrap();
    symlink(&elsewhere, &fixture.places.applications).unwrap();
    symlink(fixture.places.launcher_program(), fixture.places.program()).unwrap();
    let release = fixture.launcher_release("0.2.0", &program("0.2.0"));
    for command in [check(APPLE), manifest_only(&release)] {
        let failure = fixture.run(&command).unwrap_err();
        assert!(failure.to_string().contains("is a link"), "{failure}");
    }
    assert!(!ran.exists());
}

#[test]
fn an_installed_program_in_a_folder_others_can_write_is_not_run() {
    // Group write is refused on macOS only, as for staging.
    #[derive(PartialEq)]
    enum Folder {
        Bin,
        Applications,
        Programs,
    }
    for (target, which, mode) in [
        (TARGET, Folder::Bin, 0o757),
        (TARGET, Folder::Bin, 0o777),
        (APPLE, Folder::Applications, 0o775),
        (APPLE, Folder::Applications, 0o757),
        (APPLE, Folder::Bin, 0o775),
        (APPLE, Folder::Bin, 0o777),
        (APPLE, Folder::Programs, 0o775),
        (APPLE, Folder::Programs, 0o757),
    ] {
        let fixture = Fixture::new();
        let ran = fixture.root.path().join("ran");
        let release = if target == TARGET {
            fixture.installed("0.2.0");
            fs::write(fixture.places.program(), sentinel(&ran, "0.2.0")).unwrap();
            fixture.release("0.3.0", &good(&program("0.3.0")))
        } else {
            fixture.install_launcher("0.2.1");
            fs::write(fixture.places.launcher_program(), sentinel(&ran, "0.2.1")).unwrap();
            fixture.launcher_release("0.3.0", &program("0.3.0"))
        };
        let folder = match which {
            Folder::Bin => &fixture.places.bin,
            Folder::Applications => &fixture.places.applications,
            Folder::Programs => &fixture.places.programs,
        };
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        for command in [
            check(target),
            manifest_only(&release),
            verify_only(&release),
            release,
        ] {
            let failure = fixture.run(&command).unwrap_err();
            assert_eq!(
                failure.status(),
                status::FAILED,
                "{target} {} {mode:o}: {failure}",
                folder.display()
            );
            assert!(
                failure.to_string().contains("other accounts can change"),
                "{failure}"
            );
        }
        assert!(!ran.exists(), "{target} {} {mode:o}", folder.display());
    }
}

#[test]
fn a_program_folder_others_can_write_is_refused() {
    let fixture = Fixture::new();
    make_dir(&fixture.places.programs).unwrap();
    fs::set_permissions(&fixture.places.share, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&fixture.places.programs, fs::Permissions::from_mode(0o777)).unwrap();
    let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
    for command in [verify_only(&release), release] {
        let failure = fixture.run(&command).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(failure.to_string().contains("other accounts"), "{failure}");
    }
    assert!(fixture.applications().is_empty());
}

#[test]
fn first_install_refuses_unmanaged_licence_files_in_core_dir() {
    for target in [TARGET, APPLE] {
        for name in TEXTS {
            let fixture = Fixture::new();
            make_dir(&fixture.places.share).unwrap();
            let existing = fixture.places.share.join(name);
            fs::write(&existing, b"unrelated project licence").unwrap();
            let release = if target == TARGET {
                fixture.release("0.2.0", &good(&program("0.2.0")))
            } else {
                fixture.launcher_release("0.2.0", &program("0.2.0"))
            };
            for command in [
                check(target),
                manifest_only(&release),
                verify_only(&release),
                release,
            ] {
                assert_eq!(
                    fixture.run(&command),
                    Err(Failure::Existing),
                    "{target} {name}"
                );
            }
            assert_eq!(
                fs::read(&existing).unwrap(),
                b"unrelated project licence",
                "{target} {name}"
            );
            assert!(!fixture.places.marker().exists(), "{target} {name}");
        }
    }
}

#[test]
fn changing_core_dir_after_linux_install_refuses_to_overwrite_unrelated_licences() {
    let fixture = Fixture::new();
    fixture.installed("0.2.0");
    let other_core = fixture.root.path().join("other-core");
    make_dir(&other_core).unwrap();
    let existing = other_core.join("LICENSE");
    fs::write(&existing, b"unrelated project licence").unwrap();
    let other_places = Places::new(&fixture.places.home, &other_core);
    let release = fixture.release("0.3.0", &good(&program("0.3.0")));
    for command in [
        check(TARGET),
        manifest_only(&release),
        verify_only(&release),
        release,
    ] {
        assert_eq!(
            execute(&command, Some(&fixture.key), &TEST_MINIMUM, &other_places),
            Err(Failure::Existing)
        );
    }
    assert_eq!(fs::read(&existing).unwrap(), b"unrelated project licence");
    assert_eq!(
        fs::read(fixture.places.program()).unwrap(),
        program("0.2.0")
    );
}

#[test]
fn retry_succeeds_after_interrupted_first_install_with_partial_texts() {
    // Case 1: first install interrupted after marker + LICENSE were written (e.g. crash before THIRD-PARTY-NOTICES).
    for target in [TARGET, APPLE] {
        let fixture = Fixture::new();
        make_dir(&fixture.places.bin).unwrap();
        make_dir(&fixture.places.share).unwrap();
        fs::set_permissions(&fixture.places.share, fs::Permissions::from_mode(0o700)).unwrap();
        let layout = Layout::of(target);
        write_marker(&fixture.places, &Version::new(0, 2, 0), layout).unwrap();
        fs::write(fixture.places.share.join("LICENSE"), b"partial").unwrap();
        let release = if target == TARGET {
            fixture.release("0.2.0", &good(&program("0.2.0")))
        } else {
            fixture.launcher_release("0.2.0", &program("0.2.0"))
        };
        assert_eq!(fixture.run(&release), Ok("0.2.0\n".to_owned()));
        assert_eq!(
            fs::read(fixture.places.share.join("LICENSE")).unwrap(),
            b"MIT"
        );
        assert_eq!(
            fs::read(fixture.places.share.join("THIRD-PARTY-NOTICES")).unwrap(),
            NOTICES
        );
    }

    // Case 2: first-install placement fails at final rename after writing marker + texts;
    // rollback removes both texts and marker so a subsequent retry succeeds cleanly.
    let fixture = Fixture::new();
    make_dir(&fixture.places.bin).unwrap();
    make_dir(fixture.places.program()).unwrap();
    let program_bytes = program("0.2.0");
    let entries = good(&program_bytes);
    let bytes = archive(&entries);
    assert!(place(&fixture.places, &bytes, &Version::new(0, 2, 0)).is_err());
    assert!(!fixture.places.marker().exists());
    for name in TEXTS {
        assert!(!fixture.places.share.join(name).exists(), "{name}");
    }
    fs::remove_dir(fixture.places.program()).unwrap();
    let retry = fixture.release("0.2.0", &entries);
    assert_eq!(fixture.run(&retry), Ok("0.2.0\n".to_owned()));
}

#[test]
fn redirected_core_dir_symlink_refuses_to_overwrite_unrelated_licences() {
    let fixture = Fixture::new();
    let dir_a = fixture.root.path().join("core-a");
    let dir_b = fixture.root.path().join("core-b");
    make_dir(&dir_a).unwrap();
    fs::set_permissions(&dir_a, fs::Permissions::from_mode(0o700)).unwrap();
    make_dir(&dir_b).unwrap();
    let unrelated = dir_b.join("LICENSE");
    fs::write(&unrelated, b"unrelated project licence").unwrap();
    let core_link = fixture.root.path().join("core-link");
    symlink(&dir_a, &core_link).unwrap();

    let places = Places::new(&fixture.places.home, &core_link);
    let install_v1 = fixture.release("0.2.0", &good(&program("0.2.0")));
    assert_eq!(
        execute(&install_v1, Some(&fixture.key), &TEST_MINIMUM, &places),
        Ok(Done::from("0.2.0\n".to_owned()))
    );

    // Redirect the symlink to another directory holding unrelated licence files.
    fs::remove_file(&core_link).unwrap();
    symlink(&dir_b, &core_link).unwrap();

    let upgrade_v2 = fixture.release("0.3.0", &good(&program("0.3.0")));
    for command in [
        check(TARGET),
        manifest_only(&upgrade_v2),
        verify_only(&upgrade_v2),
        upgrade_v2,
    ] {
        assert_eq!(
            execute(&command, Some(&fixture.key), &TEST_MINIMUM, &places),
            Err(Failure::Existing)
        );
    }
    assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated project licence");
}

#[test]
fn linux_refuses_core_dir_with_embedded_newline() {
    let fixture = Fixture::new();
    let bad_dir = fixture.root.path().join("bad\ndir");
    let places = Places::new(&fixture.places.home, &bad_dir);
    let release = fixture.release("0.2.0", &good(&program("0.2.0")));
    for command in [check(TARGET), release] {
        let err = execute(&command, Some(&fixture.key), &TEST_MINIMUM, &places).unwrap_err();
        assert_eq!(err.status(), status::FAILED, "{err}");
    }
}

#[test]
fn failed_rollback_cleanup_preserves_marker_so_retry_recovers() {
    let fixture = Fixture::new();
    make_dir(&fixture.places.bin).unwrap();
    make_dir(&fixture.places.share).unwrap();
    // Simulate a first install where marker + LICENSE were written, then cleanup
    // cannot remove LICENSE because the share folder became read-only.
    write_marker(&fixture.places, &Version::new(0, 2, 0), Layout::Program).unwrap();
    let license = fixture.places.share.join("LICENSE");
    fs::write(&license, b"partial").unwrap();
    fs::set_permissions(&fixture.places.share, fs::Permissions::from_mode(0o555)).unwrap();
    rollback_first_install(&fixture.places, remove_texts(&fixture.places));
    // Rollback preserves the marker when licence cleanup failed, so once the
    // folder is writable again a retry completes cleanly instead of returning
    // Failure::Existing.
    assert!(fixture.places.marker().exists());
    // Retrying with a different, empty Core directory must not discard that
    // recovery marker.
    let other_dir = fixture.root.path().join("other-empty");
    let other_places = Places::new(&fixture.places.home, &other_dir);
    assert_eq!(
        execute(
            &check(TARGET),
            Some(&fixture.key),
            &TEST_MINIMUM,
            &other_places
        ),
        Err(Failure::Existing)
    );
    fs::set_permissions(&fixture.places.share, fs::Permissions::from_mode(0o700)).unwrap();
    let retry = fixture.release("0.2.0", &good(&program("0.2.0")));
    assert_eq!(fixture.run(&retry), Ok("0.2.0\n".to_owned()));
    assert_eq!(fs::read(&license).unwrap(), b"MIT");
}

#[test]
fn fresh_install_creates_core_root_with_0700_and_refuses_loose_existing_mode() {
    let linux = Fixture::new();
    linux.installed("0.2.0");
    assert_eq!(
        fs::metadata(&linux.places.share).unwrap().mode() & 0o777,
        0o700
    );

    let mac = Fixture::new();
    mac.install_launcher("0.2.0");
    assert_eq!(
        fs::metadata(&mac.places.share).unwrap().mode() & 0o777,
        0o700
    );

    // An existing user-managed Core directory with mode 0600, 0750, or 0755 is
    // refused with actionable remediation while preserving its permissions
    // untouched; tightening to 0700 unblocks installation.
    for (target, mode) in [
        (TARGET, 0o600),
        (APPLE, 0o600),
        (TARGET, 0o750),
        (TARGET, 0o755),
        (APPLE, 0o755),
    ] {
        let existing = Fixture::new();
        fs::create_dir_all(&existing.places.share).unwrap();
        fs::set_permissions(&existing.places.share, fs::Permissions::from_mode(mode)).unwrap();
        let release = if target == TARGET {
            existing.release("0.2.0", &good(&program("0.2.0")))
        } else {
            existing.launcher_release("0.2.0", &program("0.2.0"))
        };
        for command in [
            check(target),
            manifest_only(&release),
            verify_only(&release),
        ] {
            let failure = existing.run(&command).unwrap_err();
            assert_eq!(
                failure.status(),
                status::FAILED,
                "{target} {mode:o}: {failure}"
            );
            assert!(
                failure.to_string().contains("chmod 700"),
                "{target} {mode:o}: {failure}"
            );
            assert!(
                failure.to_string().contains("AGENT_INTERFACE_CORE_DIR"),
                "{target} {mode:o}: {failure}"
            );
        }
        let failure = existing.run(&release).unwrap_err();
        assert_eq!(
            failure.status(),
            status::FAILED,
            "{target} {mode:o}: {failure}"
        );
        assert!(
            failure.to_string().contains("chmod 700"),
            "{target} {mode:o}: {failure}"
        );
        assert_eq!(
            fs::metadata(&existing.places.share).unwrap().mode() & 0o777,
            mode,
            "existing Core directory permissions must remain untouched"
        );
        assert!(!existing.places.marker().exists());

        fs::set_permissions(&existing.places.share, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(existing.run(&release), Ok("0.2.0\n".to_owned()));
        assert_eq!(
            fs::metadata(&existing.places.share).unwrap().mode() & 0o777,
            0o700
        );
    }

    // For an already-managed installation whose Core directory mode drifted,
    // remediation suggests `chmod 700` without recommending a different
    // `AGENT_INTERFACE_CORE_DIR` (which would conflict with the marker).
    for (target, mode) in [(TARGET, 0o600), (TARGET, 0o755), (APPLE, 0o600)] {
        let managed = Fixture::new();
        if target == TARGET {
            managed.installed("0.2.0");
        } else {
            managed.install_launcher("0.2.0");
        }
        fs::set_permissions(&managed.places.share, fs::Permissions::from_mode(mode)).unwrap();
        let upgrade = if target == TARGET {
            managed.release("0.3.0", &good(&program("0.3.0")))
        } else {
            managed.launcher_release("0.3.0", &program("0.3.0"))
        };
        for command in [check(target), verify_only(&upgrade)] {
            let failure = managed.run(&command).unwrap_err();
            assert_eq!(
                failure.status(),
                status::FAILED,
                "{target} {mode:o}: {failure}"
            );
            assert!(
                failure.to_string().contains("chmod 700"),
                "{target} {mode:o}: {failure}"
            );
            assert!(
                !failure.to_string().contains("AGENT_INTERFACE_CORE_DIR"),
                "{target} {mode:o}: {failure}"
            );
        }
        // Restore 0700 so tempdir cleanup and upgrade both succeed.
        fs::set_permissions(&managed.places.share, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(managed.run(&upgrade), Ok("0.3.0\n".to_owned()));
    }

    // An unmanaged executable collision in ~/.local/bin must still report
    // Failure::Existing even when an existing Core directory has mode 0600.
    for target in [TARGET, APPLE] {
        let unmanaged = Fixture::new();
        make_dir(&unmanaged.places.bin).unwrap();
        fs::write(unmanaged.places.program(), b"unmanaged").unwrap();
        fs::create_dir_all(&unmanaged.places.share).unwrap();
        fs::set_permissions(&unmanaged.places.share, fs::Permissions::from_mode(0o600)).unwrap();
        let release = if target == TARGET {
            unmanaged.release("0.2.0", &good(&program("0.2.0")))
        } else {
            unmanaged.launcher_release("0.2.0", &program("0.2.0"))
        };
        for command in [check(target), verify_only(&release)] {
            assert_eq!(
                unmanaged.run(&command),
                Err(Failure::Existing),
                "{target}: unmanaged executable must take precedence over 0600 Core dir"
            );
        }
        assert_eq!(
            unmanaged.run(&release),
            Err(Failure::Existing),
            "{target}: unmanaged executable must take precedence over 0600 Core dir"
        );
        fs::set_permissions(&unmanaged.places.share, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // A replaced macOS launcher link with a retained marker must also report
    // Failure::Existing before a 0600 Core directory triggers chmod guidance.
    let replaced_link = Fixture::new();
    replaced_link.install_launcher("0.2.0");
    fs::remove_file(replaced_link.places.program()).unwrap();
    fs::write(replaced_link.places.program(), b"unmanaged").unwrap();
    fs::set_permissions(
        &replaced_link.places.share,
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let upgrade = replaced_link.launcher_release("0.3.0", &program("0.3.0"));
    for command in [check(APPLE), verify_only(&upgrade)] {
        assert_eq!(
            replaced_link.run(&command),
            Err(Failure::Existing),
            "replaced launcher link must take precedence over 0600 Core dir"
        );
    }
    assert_eq!(
        replaced_link.run(&upgrade),
        Err(Failure::Existing),
        "replaced launcher link must take precedence over 0600 Core dir"
    );
    fs::set_permissions(
        &replaced_link.places.share,
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();

    // A traversable foreign-owned directory (e.g. 0755) must not fail early
    // before unmanaged-file collision checks, and foreign ownership failures
    // must give ownership-specific remediation without suggesting chmod 700.
    let foreign = Fixture::new();
    fs::create_dir_all(&foreign.places.share).unwrap();
    fs::set_permissions(&foreign.places.share, fs::Permissions::from_mode(0o755)).unwrap();
    let other_uid = own().unwrap().wrapping_add(1);
    assert_eq!(
        check_core_root_traversable(&foreign.places, other_uid, false),
        Ok(())
    );
    for managed in [false, true] {
        let failure = core_root_private(&foreign.places, other_uid, managed).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(
            failure.to_string().contains("belongs to another account"),
            "{failure}"
        );
        assert!(!failure.to_string().contains("chmod 700"), "{failure}");
        assert_eq!(
            failure.to_string().contains("AGENT_INTERFACE_CORE_DIR"),
            !managed,
            "{failure}"
        );
    }
}
