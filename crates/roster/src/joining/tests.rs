use super::Machine;
use agent_interface_test_support::unix_http;

#[test]
fn only_an_absent_or_refusing_service_socket_says_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let machine = Machine::at(dir.path());
    assert_eq!(Machine::at(&dir.path().join("missing")).listening(), None);
    assert_eq!(machine.listening(), Some(false));

    let (socket, silent) = unix_http::bind_private(dir.path(), "service.sock").unwrap();
    assert_eq!(machine.listening(), Some(true));
    drop(silent);
    assert_eq!(machine.listening(), Some(false));

    std::fs::remove_file(&socket).unwrap();
    std::fs::write(socket, "").unwrap();
    assert_eq!(machine.listening(), None);
}
