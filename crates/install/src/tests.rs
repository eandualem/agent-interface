use std::{io::Seek, os::unix::fs::symlink};

use minisign::KeyPair;
use sha2::{Digest, Sha256};
use tar::EntryType;

use super::*;

/// The lowest Agent Backbone these tests pass to the commands. The app
/// passes roster's `MINIMUM_BACKBONE`; these tests check the comparison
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

    /// Runs `command`. A child another test starts holds a copy of this
    /// fixture's lock on `~/Applications` from its fork until its exec, so a
    /// refusal for a running installation is tried again for a moment; only
    /// the tests start programs from several threads.
    fn run(&self, command: &Command) -> Result<String, Failure> {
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

    fn run_once(&self, command: &Command) -> Result<String, Failure> {
        execute(command, Some(&self.key), &TEST_MINIMUM, &self.places)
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

/// Makes `path` and any missing folder above it as the installer does, mode
/// 0755, so a test passes under any umask.
fn make_dir(path: impl AsRef<Path>) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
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
        let release = match target {
            TARGET => fixture.release("0.2.0", &good(&program("0.2.0"))),
            _ => fixture.bundle_release("0.2.0"),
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
            let release = match target {
                TARGET => fixture.release(&version, &good(&program(&version))),
                _ => fixture.bundle_release(&version),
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
fn a_launcher_bundle_replaces_a_bundle_that_held_the_program() {
    let fixture = Fixture::new();
    fixture.install_bundle("0.2.0");
    let service = &fixture.places.service;
    make_dir(service.parent().unwrap()).unwrap();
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

/// A program that reports `version` and leaves `ran` behind if it runs.
fn sentinel(ran: &Path, version: &str) -> Vec<u8> {
    format!(
        "#!/bin/sh\ntouch '{}'\necho 'backbone {version}'\n",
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
            _ => fixture.release_for(APPLE, "0.2.0", &raw_archive(&bundle_entries(&program))),
        };
        if accepted {
            assert_eq!(
                fixture.run(&release),
                Ok("0.2.0\n".into()),
                "{target} {mode:o}"
            );
            assert_eq!(fixture.bin(), [MARKER, "backbone"]);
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
    assert_eq!(fixture.bin(), [MARKER, "backbone"]);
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
fn a_link_inside_the_bundle_is_not_followed() {
    for part in ["Contents", "Contents/MacOS"] {
        for linked in [true, false] {
            let fixture = Fixture::new();
            fixture.install_bundle("0.3.0");
            if !linked {
                fs::remove_file(fixture.places.program()).unwrap();
            }
            // The same program path, reached through a link to elsewhere.
            let outside = fixture.root.path().join("outside");
            let folder = match part {
                "Contents" => outside.join("MacOS"),
                _ => outside.clone(),
            };
            make_dir(&folder).unwrap();
            let ran = fixture.root.path().join("ran");
            fs::write(folder.join("backbone"), sentinel(&ran, "0.9.0")).unwrap();
            fs::set_permissions(folder.join("backbone"), fs::Permissions::from_mode(0o755))
                .unwrap();
            let inside = fixture.places.bundle().join(part);
            fs::remove_dir_all(&inside).unwrap();
            symlink(&outside, &inside).unwrap();
            let release = fixture.bundle_release("0.3.0");
            // Verifying is allowed, as with any Backbone that is not the
            // installer's; checking and installing are not.
            assert!(fixture.run(&manifest_only(&release)).is_ok(), "{part}");
            for command in [check(APPLE), release] {
                assert_eq!(fixture.run(&command), Err(Failure::Earlier), "{part}");
            }
            assert!(!ran.exists(), "{part}, linked {linked}");
            assert!(
                fs::symlink_metadata(&inside).unwrap().is_symlink(),
                "{part}"
            );
        }
    }
}

#[test]
fn an_applications_folder_replaced_during_the_install_changes_nothing() {
    for (verify, answers) in [(true, true), (false, true), (true, false), (false, false)] {
        let fixture = Fixture::new();
        fixture.install_bundle("0.2.0");
        let applications = &fixture.places.applications;
        make_dir(applications.join(".agent-backbone.left/previous")).unwrap();
        let marker = fs::read(fixture.places.marker()).unwrap();
        // Run in its unpacking folder, the new program moves ~/Applications
        // aside and makes another, with a folder of its own under the
        // unpacking folder's name, then answers or fails.
        let moving = format!(
            "#!/bin/sh\ns=\"${{0%/*/*/*/*}}\"\na=\"${{s%/*}}\"\n[ -d \"$a.moved\" ] || {{ mv \"$a\" \"$a.moved\" && mkdir -p \"$a/${{s##*/}}\" && touch \"$a/${{s##*/}}/kept\"; }}\n{}\n",
            if answers {
                "echo 'backbone 0.3.0'"
            } else {
                "exit 1"
            }
        );
        let release = fixture.release_for(
            APPLE,
            "0.3.0",
            &raw_archive(&bundle_entries(moving.as_bytes())),
        );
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
            .find(|name| name.starts_with(STAGING) && *name != ".agent-backbone.left")
            .unwrap();
        assert!(
            moved.join(".agent-backbone.left/previous").is_dir(),
            "{case}"
        );
        assert_eq!(
            fs::read(moved.join(BUNDLE).join(BUNDLE_PROGRAM)).unwrap(),
            program("0.2.0"),
            "{case}"
        );
        // The folder now there is not touched by its path: what it holds
        // under the same name stays, and no bundle went into it.
        assert_eq!(fixture.applications(), [ours.as_str()], "{case}");
        assert_eq!(names(&applications.join(ours)), ["kept"], "{case}");
        assert_eq!(fs::read(fixture.places.marker()).unwrap(), marker, "{case}");
        assert_eq!(
            fs::read_link(fixture.places.program()).unwrap(),
            fixture.places.bundle_program(),
            "{case}"
        );
    }
}

#[test]
fn a_linked_applications_folder_is_refused() {
    let fixture = Fixture::new();
    let elsewhere = fixture.root.path().join("elsewhere");
    make_dir(elsewhere.join(".agent-backbone.kept")).unwrap();
    make_dir(fixture.places.applications.parent().unwrap()).unwrap();
    symlink(&elsewhere, &fixture.places.applications).unwrap();
    let release = fixture.bundle_release("0.2.0");
    for command in [verify_only(&release), release] {
        let failure = fixture.run(&command).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(failure.to_string().contains("is a link"), "{failure}");
    }
    assert_eq!(names(&elsewhere), [".agent-backbone.kept"]);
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
        let release = fixture.bundle_release("0.2.0");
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
    let program = elsewhere.join(BUNDLE).join(BUNDLE_PROGRAM);
    make_dir(program.parent().unwrap()).unwrap();
    fs::write(&program, sentinel(&ran, "0.2.0")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    make_dir(&fixture.places.bin).unwrap();
    write_marker(&fixture.places, &Version::new(0, 2, 0), Layout::Bundle).unwrap();
    symlink(&elsewhere, &fixture.places.applications).unwrap();
    symlink(fixture.places.bundle_program(), fixture.places.program()).unwrap();
    let release = fixture.bundle_release("0.2.0");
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
        // An owned install whose program would run for its version: with
        // the bundle, the one in it, with the link missing; with the
        // launcher layout, the program in Backbone's folder.
        let release = if target == TARGET {
            fixture.installed("0.2.0");
            fs::write(fixture.places.program(), sentinel(&ran, "0.2.0")).unwrap();
            fixture.release("0.3.0", &good(&program("0.3.0")))
        } else if which == Folder::Programs {
            let release = fixture.launcher_release("0.2.1", &program("0.2.1"));
            assert_eq!(fixture.run(&release), Ok("0.2.1\n".into()));
            fs::write(fixture.places.launcher_program(), sentinel(&ran, "0.2.1")).unwrap();
            fixture.launcher_release("0.3.0", &program("0.3.0"))
        } else {
            fixture.install_bundle("0.2.0");
            fs::remove_file(fixture.places.program()).unwrap();
            fs::write(fixture.places.bundle_program(), sentinel(&ran, "0.2.0")).unwrap();
            fixture.bundle_release("0.3.0")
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
fn a_bundle_others_can_change_is_not_run() {
    for part in ["", "Contents", "Contents/MacOS", "Contents/MacOS/backbone"] {
        for linked in [true, false] {
            let fixture = Fixture::new();
            let ran = fixture.root.path().join("ran");
            fixture.install_bundle("0.2.0");
            fs::write(fixture.places.bundle_program(), sentinel(&ran, "0.2.0")).unwrap();
            if !linked {
                fs::remove_file(fixture.places.program()).unwrap();
            }
            let path = match part {
                "" => fixture.places.bundle(),
                part => fixture.places.bundle().join(part),
            };
            let mode = fs::metadata(&path).unwrap().mode() & 0o777;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o020)).unwrap();
            let release = fixture.bundle_release("0.3.0");
            for command in [
                check(APPLE),
                manifest_only(&release),
                verify_only(&release),
                release,
            ] {
                let failure = fixture.run(&command).unwrap_err();
                assert_eq!(
                    failure.status(),
                    status::FAILED,
                    "{part} {linked}: {failure}"
                );
                assert!(
                    failure
                        .to_string()
                        .contains(&format!("other accounts can change {}", path.display())),
                    "{part} {linked}: {failure}"
                );
            }
            assert!(!ran.exists(), "{part} {linked}");
        }
    }
}

#[test]
fn a_program_folder_others_can_write_is_refused() {
    let fixture = Fixture::new();
    fixture.install_bundle("0.2.0");
    make_dir(&fixture.places.programs).unwrap();
    fs::set_permissions(&fixture.places.programs, fs::Permissions::from_mode(0o777)).unwrap();
    let release = fixture.launcher_release("0.2.1", &service_program("0.2.1", 0));
    for command in [verify_only(&release), release] {
        let failure = fixture.run(&command).unwrap_err();
        assert_eq!(failure.status(), status::FAILED, "{failure}");
        assert!(failure.to_string().contains("other accounts"), "{failure}");
    }
    fixture.assert_bundle("0.2.0");
}
