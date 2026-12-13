//! Verifying a release, signed here with a key the test makes.

use agent_interface_core_release::{Refusal, Release, TrustedKey, Verified, verify};
use minisign::KeyPair;
use semver::Version;
use sha2::{Digest, Sha256};

const TARGET: &str = "aarch64-apple-darwin";
const NAME: &str = "agent-interface-core-0.2.0-aarch64-apple-darwin.tar.gz";
const ARTIFACT: &[u8] = b"the release's archive";

/// A release key, and the manifest and artifact it signs.
struct Signer {
    keys: KeyPair,
}

impl Signer {
    fn new() -> Signer {
        Signer {
            keys: KeyPair::generate_unencrypted_keypair().unwrap(),
        }
    }

    fn trusted(&self) -> TrustedKey {
        TrustedKey::from_base64(&self.keys.pk.to_base64()).unwrap()
    }

    /// The text of a signature of `manifest`.
    fn sign(&self, manifest: &[u8]) -> String {
        minisign::sign(None, &self.keys.sk, manifest, None, None)
            .unwrap()
            .into_string()
    }
}

/// A manifest of `version` naming `digest` for the artifact.
fn manifest(version: &str, digest: &[u8]) -> Vec<u8> {
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "agent-interface-core-release-manifest 1\nversion {version}\nartifact {TARGET} {NAME} {hex}\n"
    )
    .into_bytes()
}

fn installed() -> Version {
    Version::new(0, 2, 0)
}

fn release<'a>(manifest: &'a [u8], signature: &'a str, artifact: &'a [u8]) -> Release<'a> {
    Release {
        manifest,
        signature,
        target: TARGET,
        artifact,
    }
}

#[test]
fn a_good_artifact_passes() {
    let signer = Signer::new();
    for version in ["0.2.0", "0.3.0"] {
        let manifest = manifest(version, &Sha256::digest(ARTIFACT));
        let signature = signer.sign(&manifest);

        let verified = verify(
            &release(&manifest, &signature, ARTIFACT),
            &signer.trusted(),
            &installed(),
        );

        assert_eq!(
            verified,
            Ok(Verified {
                version: Version::parse(version).unwrap(),
                name: NAME.into(),
            })
        );
    }
}

#[test]
fn a_changed_byte_of_the_manifest_breaks_its_signature() {
    let signer = Signer::new();
    let manifest = manifest("0.3.0", &Sha256::digest(ARTIFACT));
    let signature = signer.sign(&manifest);
    let mut changed = manifest.clone();
    // The version 0.3.0 becomes 0.4.0.
    let at = changed.iter().position(|byte| *byte == b'3').unwrap();
    changed[at] = b'4';

    let refused = verify(
        &release(&changed, &signature, ARTIFACT),
        &signer.trusted(),
        &installed(),
    );

    assert_eq!(refused, Err(Refusal::BadSignature));
}

#[test]
fn a_release_signed_by_another_key_is_refused() {
    let (signer, other) = (Signer::new(), Signer::new());
    let manifest = manifest("0.3.0", &Sha256::digest(ARTIFACT));
    let signature = other.sign(&manifest);

    let refused = verify(
        &release(&manifest, &signature, ARTIFACT),
        &signer.trusted(),
        &installed(),
    );

    assert_eq!(refused, Err(Refusal::WrongKey));
}

#[test]
fn an_artifact_whose_digest_differs_is_refused() {
    let signer = Signer::new();
    let wrong = manifest("0.3.0", &Sha256::digest(b"another archive"));
    let right = manifest("0.3.0", &Sha256::digest(ARTIFACT));
    let mut changed = ARTIFACT.to_vec();
    changed[0] ^= 1;
    let refused = Refusal::WrongDigest { name: NAME.into() };

    for (manifest, artifact) in [(&wrong, ARTIFACT), (&right, &changed[..])] {
        let signature = signer.sign(manifest);
        let verified = verify(
            &release(manifest, &signature, artifact),
            &signer.trusted(),
            &installed(),
        );
        assert_eq!(verified, Err(refused.clone()));
    }
}

#[test]
fn nothing_unsigned_is_read() {
    let signer = Signer::new();
    let manifest = b"not a manifest".to_vec();
    let signature = signer.sign(&manifest);
    let trusted = signer.trusted();

    let unreadable = verify(
        &release(&manifest, "not a signature", ARTIFACT),
        &trusted,
        &installed(),
    );
    assert_eq!(unreadable, Err(Refusal::UnreadableSignature));
    let malformed = verify(
        &release(&manifest, &signature, ARTIFACT),
        &trusted,
        &installed(),
    );
    assert!(
        matches!(malformed, Err(Refusal::Malformed(_))),
        "{malformed:?}"
    );
}

#[test]
fn an_older_version_is_refused() {
    let signer = Signer::new();
    let manifest = manifest("0.1.9", &Sha256::digest(ARTIFACT));
    let signature = signer.sign(&manifest);

    let refused = verify(
        &release(&manifest, &signature, ARTIFACT),
        &signer.trusted(),
        &installed(),
    );

    assert_eq!(
        refused,
        Err(Refusal::Older {
            installed: installed(),
            offered: Version::new(0, 1, 9),
        })
    );
}
