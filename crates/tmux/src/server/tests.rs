use super::*;
use crate::{
    connection::{Connection, connect_selected},
    own::tests::{Computer, lines, script},
};
use agent_interface_test_support::TmuxServer;
use std::{fs, os::unix::net::UnixListener, time::Instant};

/// A stand-in for a tmux of this version. It notes each question to a server
/// in `asked`, and answers what stands in the file `server`.
fn speaks(computer: &Computer, path: &Path, version: &str) {
    script(
        path,
        &format!(
            "[ \"$1\" != -V ] || {{ echo 'tmux {version}'; exit; }}\n\
             echo >>'{}'\ncat '{}'",
            computer.at("asked").display(),
            computer.at("server").display(),
        ),
    );
}

/// As [`speaks`], but older than the server, which drops it unheard.
fn unheard(computer: &Computer, path: &Path, version: &str) {
    script(
        path,
        &format!(
            "[ \"$1\" != -V ] || {{ echo 'tmux {version}'; exit; }}\n\
             echo >>'{}'\necho 'server exited unexpectedly' >&2\nexit 1",
            computer.at("asked").display(),
        ),
    );
}

impl Computer {
    fn server_says(&self, version: &str) {
        fs::write(self.at("server"), format!("{version}\n")).unwrap();
    }

    fn for_server(&self, socket: &Path) -> io::Result<PathBuf> {
        self.places(|places| places.for_server(socket, false))
    }

    fn asked(&self) -> usize {
        lines(&self.at("asked"))
    }

    fn connect(&self, server: &TmuxServer) -> io::Result<Connection> {
        let socket = server.socket().unwrap();
        self.places(|places| connect_selected(places, &socket, TmuxServer::SESSION, None, false))
    }
}

#[test]
fn a_server_older_than_an_update_gets_the_kept_tmux() {
    let computer = Computer::new();
    speaks(&computer, &computer.own(), "3.9");
    speaks(&computer, &computer.kept("3.8a"), "3.8a");
    speaks(&computer, &computer.kept("3.10"), "3.10");
    computer.server_says("3.8a");
    let socket = computer.at("socket");
    let listener = UnixListener::bind(&socket).unwrap();
    assert_eq!(computer.for_server(&socket).unwrap(), computer.kept("3.8a"));
    assert_eq!(computer.for_server(&socket).unwrap(), computer.kept("3.8a"));
    assert_eq!(computer.asked(), 1, "one question for one server");

    // It is gone, as after a restart of the computer, and left its socket.
    drop(listener);
    assert_eq!(computer.for_server(&socket).unwrap(), computer.own());
    // Another one took its place.
    fs::remove_file(&socket).unwrap();
    let _listener = UnixListener::bind(&socket).unwrap();
    computer.server_says("3.9");
    assert_eq!(computer.for_server(&socket).unwrap(), computer.own());
    assert_eq!(computer.asked(), 2);

    // The next update replaces the file that was chosen.
    fs::rename(computer.own(), computer.kept("3.9")).unwrap();
    speaks(&computer, &computer.own(), "3.11");
    assert_eq!(computer.for_server(&socket).unwrap(), computer.kept("3.9"));
}

#[test]
fn a_server_whose_version_is_not_here_gets_the_nearest_not_the_newest() {
    let computer = Computer::new();
    speaks(&computer, &computer.at("path/tmux"), "3.5a");
    speaks(&computer, &computer.own(), "3.8a");
    computer.server_says("3.4");
    let socket = computer.at("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    assert_eq!(
        computer.for_server(&socket).unwrap(),
        computer.at("path/tmux")
    );
}

/// An attach of the newer one could be a wait of three seconds for nothing.
#[test]
fn an_older_tmux_that_the_server_answers_comes_before_any_newer_one() {
    let computer = Computer::new();
    speaks(&computer, &computer.at("path/tmux"), "3.4");
    speaks(&computer, &computer.own(), "3.8a");
    computer.server_says("3.5a");
    let socket = computer.at("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    let to_attach = computer.places(|places| places.for_server(&socket, true));
    assert_eq!(to_attach.unwrap(), computer.at("path/tmux"));
}

#[test]
fn an_older_tmux_that_the_server_drops_costs_one_question() {
    let computer = Computer::new();
    unheard(&computer, &computer.at("path/tmux"), "3.5a");
    speaks(&computer, &computer.own(), "3.8a");
    computer.server_says("3.6a");
    let socket = computer.at("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    for _ in 0..2 {
        let to_attach = computer.places(|places| places.for_server(&socket, true));
        assert_eq!(to_attach.unwrap(), computer.own());
    }
    assert_eq!(
        computer.asked(),
        2,
        "the server's version, and the older one"
    );
}

/// Only a server that drops it unheard says something of the versions.
#[test]
fn an_older_tmux_that_fails_once_for_another_reason_is_asked_again() {
    let computer = Computer::new();
    let failed = computer.at("failed");
    script(
        &computer.at("path/tmux"),
        &format!(
            "[ \"$1\" != -V ] || {{ echo 'tmux 3.4'; exit; }}\n\
             [ ! -e '{failed}' ] || exec cat '{}'\n\
             : >'{failed}'\necho 'no space left on device' >&2\nexit 1",
            computer.at("server").display(),
            failed = failed.display(),
        ),
    );
    speaks(&computer, &computer.own(), "3.8a");
    computer.server_says("3.5a");
    let socket = computer.at("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    let to_attach = || computer.places(|places| places.for_server(&socket, true));
    to_attach().unwrap();
    assert!(failed.exists());
    assert_eq!(to_attach().unwrap(), computer.at("path/tmux"));
}

#[test]
fn who_has_only_a_tmux_of_their_own_pays_for_no_question() {
    let computer = Computer::new();
    speaks(&computer, &computer.at("path/tmux"), "3.9");
    computer.server_says("3.8a");
    let socket = computer.at("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    assert_eq!(
        computer.for_server(&socket).unwrap(),
        computer.at("path/tmux")
    );
    assert_eq!(computer.asked(), 0);
}

#[test]
fn a_server_newer_than_every_tmux_here_is_said_until_one_fits() {
    let computer = Computer::new();
    unheard(&computer, &computer.own(), "3.4");
    let socket = computer.at("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    for _ in 0..2 {
        let error = computer.for_server(&socket).unwrap_err();
        assert!(mismatched(&error), "{error}");
        assert!(error.to_string().contains("a newer tmux than any"));
    }
    assert_eq!(computer.asked(), 1);
    // Installed meanwhile, at another path than the one that was tried.
    computer.server_says("3.8a");
    speaks(&computer, &computer.at("fixed/tmux"), "3.8a");
    assert_eq!(
        computer.for_server(&socket).unwrap(),
        computer.at("fixed/tmux")
    );
}

#[test]
fn only_a_tmux_the_app_would_use_is_named_as_a_way_out() {
    let said = |version: &str| {
        let server = Some(version.to_owned());
        Mismatch { server }.to_string()
    };
    assert!(said("3.5a").ends_with("Or install tmux 3.5a to keep it."));
    let old = said("3.3a");
    assert!(old.starts_with("This terminal runs on tmux 3.3a,"), "{old}");
    assert!(
        old.ends_with("what runs in this terminal ends then."),
        "{old}"
    );
}

const FOLDER: &str = "AGENT_INTERFACE_TEST_TWO_TMUX";

/// Two of the person's own, and the server drops the first unheard. Before,
/// the first opening failed and only the second one took the other.
#[test]
fn the_first_opening_takes_the_tmux_that_fits() {
    // A test cannot change its own PATH.
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("1"), folder.path().join("2"));
    let real = connection::tmux_binary().unwrap();
    script(
        &first.join("tmux"),
        "[ \"$1\" != -V ] || { echo 'tmux 3.4'; exit; }\n\
         echo 'server exited unexpectedly' >&2\nexit 1",
    );
    // The real one, and its server, under a version that is newer.
    script(
        &second.join("tmux"),
        &format!(
            "case \"$*\" in\n\
             -V) echo 'tmux 99.1' ;;\n\
             *'#{{version}}'*) echo 99.1 ;;\n\
             *) exec '{}' \"$@\" ;;\n\
             esac",
            real.display()
        ),
    );
    let server = TmuxServer::start().unwrap();
    std::os::unix::fs::symlink(server.socket().unwrap(), folder.path().join("socket")).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "server::tests::on_a_computer_with_two_tmux",
        ])
        .env(FOLDER, folder.path())
        .env("HOME", folder.path())
        .env("PATH", std::env::join_paths([first, second]).unwrap())
        .status()
        .unwrap();
    assert!(status.success());
    // Under another name than the one above it would not be found, nor fail.
    let ran = folder.path().join("ran").exists();
    assert!(ran, "the test with the other PATH did not run");
}

#[test]
#[ignore = "run by the test above, with a PATH of its own"]
fn on_a_computer_with_two_tmux() {
    let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) else {
        return;
    };
    fs::write(folder.join("ran"), "").unwrap();
    let socket = folder.join("socket").canonicalize().unwrap();
    let mut connection = connection::connect(&socket, TmuxServer::SESSION).unwrap();
    let _ = connection.client.kill();
    let _ = connection.client.wait();
}

/// The computer's real tmux under another version. What its control client
/// does is `attach`; it notes each one in `tried`, and the server lists it.
fn disguised(computer: &Computer, attach: &str) -> PathBuf {
    let real = connection::tmux_binary().unwrap();
    script(
        &computer.at("path/tmux"),
        &format!(
            "case \"$*\" in\n\
             -V) echo 'tmux 99.1' ;;\n\
             *attach-session*) echo $$ >>'{tried}'; {attach} ;;\n\
             *list-clients*) echo \"$(tail -n 1 '{tried}') $('{real}' -S \"$4\" \\\n\
             display-message -p '#{{pid}}/#{{session_created}}/#{{session_id}}')\" ;;\n\
             *) exec '{real}' \"$@\" ;;\n\
             esac",
            tried = computer.at("tried").display(),
            real = real.display(),
        ),
    );
    real
}

/// Seen between a newer tmux and a server older than 3.6: every command is
/// answered, and the control client is listed, but never says a byte.
#[test]
fn a_server_whose_client_stays_silent_is_tried_once() {
    let computer = Computer::new();
    let server = TmuxServer::start().unwrap();
    let real = disguised(&computer, "exec sleep 60");
    let version = server
        .run(&["display-message", "-p", "#{version}"])
        .unwrap();
    let error = computer.connect(&server).err().unwrap();
    assert!(mismatched(&error), "{error}");
    let runs_on = format!("This terminal runs on tmux {},", version.trim());
    assert!(error.to_string().starts_with(&runs_on), "{error}");
    let again = Instant::now();
    assert!(mismatched(&computer.connect(&server).err().unwrap()));
    assert!(again.elapsed() < Duration::from_secs(1));
    assert_eq!(lines(&computer.at("tried")), 1);
    // Its other commands still work with the one that was tried.
    let socket = server.socket().unwrap();
    assert_eq!(
        computer.for_server(&socket).unwrap(),
        computer.at("path/tmux")
    );
    // The fitting one is installed meanwhile, and the other stays first.
    std::os::unix::fs::symlink(real, computer.at("fixed/tmux")).unwrap();
    let mut connection = computer.connect(&server).unwrap();
    let _ = connection.client.kill();
    let _ = connection.client.wait();
    assert_eq!(lines(&computer.at("tried")), 1);
}

/// Without the app's folder the first one is tried without a question. It says
/// nothing of a nearer one.
#[test]
fn a_nearer_tmux_is_tried_after_one_that_stayed_silent() {
    let computer = Computer::new();
    let server = TmuxServer::start().unwrap();
    let real = disguised(&computer, "exec sleep 60");
    script(
        &computer.at("fixed/tmux"),
        &format!(
            "[ \"$1\" != -V ] || {{ echo 'tmux 98.1'; exit; }}\nexec '{}' \"$@\"",
            real.display()
        ),
    );
    let mut connection = computer.connect(&server).unwrap();
    let _ = connection.client.kill();
    let _ = connection.client.wait();
    assert_eq!(lines(&computer.at("tried")), 1);
}

/// Its session ended just then, or somebody detached it: a near version fits.
#[test]
fn a_client_that_ends_by_itself_says_nothing_of_the_versions() {
    let computer = Computer::new();
    let server = TmuxServer::start().unwrap();
    disguised(&computer, "exit 1");
    for tried in 1..=2 {
        let error = computer.connect(&server).err().unwrap();
        assert!(!mismatched(&error), "{error}");
        assert_eq!(lines(&computer.at("tried")), tried);
    }
}

/// It was slow to start, which says nothing of the versions either.
#[test]
fn a_silent_client_that_is_never_listed_is_tried_again() {
    let computer = Computer::new();
    let server = TmuxServer::start().unwrap();
    // The server lists another one in its place.
    let tried = computer.at("tried");
    let attach = format!("echo 0 >>'{}'; exec sleep 60", tried.display());
    disguised(&computer, &attach);
    for attempt in 1..=2 {
        let error = computer.connect(&server).err().unwrap();
        assert!(!mismatched(&error), "{error}");
        assert_eq!(lines(&tried), 2 * attempt);
    }
}
