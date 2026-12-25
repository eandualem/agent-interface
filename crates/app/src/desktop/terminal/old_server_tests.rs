//! An ordinary pane whose shell runs on a server that no tmux here can open,
//! as after an update of tmux.

use super::*;
use crate::desktop::tests::allow_external_wakes;
use agent_interface_store::Store;
use gpui::TestAppContext;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

const FOLDER: &str = "AGENT_INTERFACE_TEST_OLD_SERVER";

/// `restart` ends the server as a restart of the computer does: the socket
/// stays behind. The pane's sentence promises what comes then.
#[test]
fn a_pane_that_no_tmux_can_open_opens_anew_after_a_restart() {
    // A test cannot change its own PATH, and the real tmux must not be on it.
    let folder = tempfile::tempdir().unwrap();
    let real = agent_interface_tmux::connection::tmux_binary().unwrap();
    let path = folder.path().join("path");
    fs::create_dir(&path).unwrap();
    std::os::unix::fs::symlink("/usr/bin/env", path.join("env")).unwrap();
    // The computer's tmux, saying another version. What it can do with a
    // server stands in the file `mode`.
    let script = format!(
        "#!/bin/sh\n\
         [ \"$1\" != -V ] || {{ echo 'tmux 99.1'; exit; }}\n\
         read mode <'{at}/mode'\n\
         case \"$mode $*\" in\n\
         refused*) echo 'server exited unexpectedly' >&2; exit 1 ;;\n\
         shut*attach-session*) echo $$ >>'{at}/tried'; exec /bin/sleep 60 ;;\n\
         shut*list-clients*) while read pid; do last=$pid; done <'{at}/tried'\n\
         echo \"$last $('{real}' -S \"$4\" display-message -p \\\n\
         '#{{pid}}/#{{session_created}}/#{{session_id}}')\"; exit ;;\n\
         esac\n\
         exec '{real}' \"$@\"\n",
        at = folder.path().display(),
        real = real.display(),
    );
    let tmux = path.join("tmux");
    fs::write(&tmux, script).unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "desktop::terminal::old_server_tests::on_a_computer_with_one_tmux",
        ])
        .env(FOLDER, folder.path())
        .env("PATH", &path)
        .env("HOME", folder.path())
        .env("SHELL", "/bin/sh")
        .status()
        .unwrap();
    assert!(status.success());
    // Under another name than the one above it would not be found, nor fail.
    let ran = folder.path().join("tried").exists();
    assert!(ran, "the test with the other PATH did not run");
}

struct Computer {
    folder: PathBuf,
    leaf: Leaf,
}

impl Computer {
    fn mode(&self, mode: &str) {
        fs::write(self.folder.join("mode"), format!("{mode}\n")).unwrap();
    }

    /// The pane as the app's start makes it, once it is open or says why not.
    fn open(&self, cx: &mut TestAppContext) -> Entity<LiveTerminal> {
        let target = Target {
            connection: None,
            leaf: self.leaf.clone(),
            directory: Some(self.folder.join("library")),
            source: Err("an ordinary shell".into()),
        };
        let environment = agent_interface_tmux::shells::Environment::capture().unwrap();
        let pane = cx.new(|cx| LiveTerminal::new(target, None, Some(environment), cx));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            if pane.read_with(cx, |pane, _| !pane.connecting) {
                return pane;
            }
            assert!(std::time::Instant::now() < deadline, "still connecting");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn asks(&self, socket: &Path, what: &str) -> String {
        let output = Command::new("tmux")
            .arg("-S")
            .arg(socket)
            .args(["display-message", "-p", what])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// End the server at once, so that it cannot take its socket along.
    fn end(&self, socket: &Path) {
        let pid = self.asks(socket, "#{pid}");
        assert!(pid.parse::<u32>().is_ok_and(|pid| pid > 1), "{pid:?}");
        let ended = Command::new("/bin/kill").args(["-KILL", &pid]).status();
        assert!(ended.unwrap().success());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::os::unix::net::UnixStream::connect(socket).is_ok() {
            assert!(std::time::Instant::now() < deadline, "the server goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(socket.exists());
    }
}

#[gpui::test]
#[ignore = "run by the test above, with a PATH of its own"]
fn on_a_computer_with_one_tmux(cx: &mut TestAppContext) {
    let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) else {
        return;
    };
    allow_external_wakes(cx);
    let (library, saved) = (folder.join("library"), folder.join("saved"));
    fs::create_dir(&library).unwrap();
    fs::create_dir(&saved).unwrap();
    let saved = saved.canonicalize().unwrap();
    drop(Store::open_or_create(&library).unwrap());
    let mut store = Store::open_existing_writable(&library).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, saved.to_str().unwrap().to_owned(), false);
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let tab = model.tab().unwrap();
    let leaf = tab.tree.leaves().into_iter().next().unwrap().clone();
    let computer = Computer { folder, leaf };
    let error = |pane: &Entity<LiveTerminal>, cx: &TestAppContext| {
        pane.read_with(cx, |pane, _| pane.error.clone())
    };

    computer.mode("fits");
    let pane = computer.open(cx);
    assert_eq!(error(&pane, cx), None);
    let socket = pane.read_with(cx, |pane, _| pane.socket.clone().unwrap());
    let version = computer.asks(&socket, "#{version}");
    drop(pane);

    computer.mode("refused");
    let said = error(&computer.open(cx), cx).unwrap();
    assert!(said.contains("a newer tmux than any"), "{said}");

    // An update of tmux, but to none that fits.
    let tmux = computer.folder.join("path/tmux");
    fs::write(&tmux, fs::read(&tmux).unwrap()).unwrap();
    computer.mode("shut");
    let runs_on = format!("This terminal runs on tmux {version},");
    for _ in 0..2 {
        let said = error(&computer.open(cx), cx).unwrap();
        assert!(said.starts_with(&runs_on), "{said}");
    }
    let tried = fs::read_to_string(computer.folder.join("tried")).unwrap();
    assert_eq!(tried.lines().count(), 1);
    computer.mode("fits");
    computer.end(&socket);

    let pane = computer.open(cx);
    assert_eq!(error(&pane, cx), None);
    assert_eq!(
        pane.read_with(cx, |pane, _| pane.socket.clone()),
        Some(socket.clone())
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while computer.asks(&socket, "#{pane_current_path}") != saved.to_str().unwrap() {
        assert!(std::time::Instant::now() < deadline, "not in its folder");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(pane);
    computer.end(&socket);
}
