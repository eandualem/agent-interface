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
