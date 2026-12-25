use super::*;
use crate::desktop::tests::write_test_script;

fn missing() -> io::Result<PathBuf> {
    Err(io::Error::from(io::ErrorKind::NotFound))
}

fn failed(failure: Failure) -> String {
    match judged(Err(failure), missing()) {
        Placed::Failed(reason) => reason,
        placed => panic!("{placed:?}"),
    }
}

#[test]
fn each_failure_says_what_a_person_can_do() {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    for (failure, starts) in [
        (
            Failure::NotWritable(denied()),
            "Agent Interface couldn't put its tmux into ~/.local/lib/agent-interface-tools.",
        ),
        (Failure::DiskFull(denied()), "The disk is full."),
        (
            Failure::FolderInPlace,
            "A folder stands where tmux belongs: ~/.local/lib/agent-interface-tools/tmux.",
        ),
        (
            Failure::DoesNotRun("Bad CPU type in executable (os error 86)".into()),
            "The tmux that comes with Agent Interface doesn't run on this Mac: Bad CPU type in executable (os error 86). Or install",
        ),
        (
            Failure::Other(io::Error::other("no such device.")),
            "Agent Interface couldn't put its tmux in place: no such device. Or install",
        ),
    ] {
        let said = failed(failure);
        assert!(said.starts_with(starts), "{said}");
        assert!(said.ends_with("then try again."), "{said}");
    }
}

/// `bring` leaves a file alone that is the package's already, and says nothing
/// of whether it runs.
#[test]
fn whether_there_is_a_tmux_to_use_decides() {
    let folder = tempfile::tempdir().unwrap();
    let hangs = write_test_script(folder.path(), "broken", "#!/bin/sh\nexit 1\n");
    let Placed::Failed(said) = judged(Ok(None), Ok(hangs)) else {
        panic!("a file that does not run is no tmux");
    };
    assert!(said.contains("doesn't run on this Mac"), "{said}");
    // An update that failed leaves the one that works.
    let works = write_test_script(folder.path(), "works", "#!/bin/sh\necho 'tmux 3.8a'\n");
    assert_eq!(
        judged(Err(Failure::FolderInPlace), Ok(works.clone())),
        Placed::Usable(works)
    );
}

#[test]
fn only_an_older_core_that_misses_the_apps_tmux_is_too_old() {
    let folder = tempfile::tempdir().unwrap();
    let core = |version: &str| {
        let script =
            format!("#!/bin/sh\n[ \"$1\" = --version ] && echo 'agent-interface {version}'\n");
        write_test_script(folder.path(), &format!("core-{version}"), &script)
    };
    let (old, new) = (core("0.5.5"), core("0.5.6"));
    let ours = own::place().unwrap();
    let misses = |core: &Path, code, message, tmux: Option<&Path>| {
        core_misses_ours(core, "/usr/bin:/bin", code, message, tmux)
    };
    assert!(misses(&old, "runtime_missing", NO_TMUX, Some(&ours)));
    assert!(!misses(&new, "runtime_missing", NO_TMUX, Some(&ours)));
    assert!(!misses(
        &core("unknown"),
        "runtime_missing",
        NO_TMUX,
        Some(&ours)
    ));
    assert!(!misses(&old, "setup_failed", NO_TMUX, Some(&ours)));
    assert!(!misses(
        &old,
        "runtime_missing",
        "The runtime is missing.",
        Some(&ours)
    ));
    assert!(!misses(
        &old,
        "runtime_missing",
        NO_TMUX,
        Some(Path::new("/usr/bin/tmux"))
    ));
    assert!(!misses(&old, "runtime_missing", NO_TMUX, None));
}
