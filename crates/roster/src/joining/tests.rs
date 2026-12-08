use super::*;
use crate::transport::tests::{local_listener, ok, serve_on};
use std::{os::unix::net::UnixListener, time::Duration};

const AWAITING: &str =
    include_str!("../profiles/setup/fixtures/join-progress-awaiting-confirmation.json");

const JOIN: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72";
const REQUEST: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f99";

/// A machine whose socket is a private fixture listener.
fn machine() -> (tempfile::TempDir, Machine, UnixListener) {
    let (directory, listener, socket) = local_listener();
    let machine = Machine {
        socket: PathBuf::from(socket),
    };
    (directory, machine, listener)
}

#[test]
fn an_answer_for_another_join_or_an_invalid_id_is_not_used() {
    let (_directory, machine, listener) = machine();
    let other = AWAITING.replace(JOIN, "019a8f3e7c2b7d4e9a1f2b3c4d5e6f00");
    let served = serve_on(listener, None, ok(&other), Duration::ZERO);
    assert_eq!(machine.progress(JOIN), Err(Error::Invalid));
    served.join().unwrap();
    for bad in ["", "../joins", "019A8F3E7C2B7D4E9A1F2B3C4D5E6F72", "1234"] {
        assert_eq!(machine.progress(bad), Err(Error::Invalid));
        assert_eq!(machine.confirm(JOIN, bad, REQUEST), Err(Error::Invalid));
    }
}
