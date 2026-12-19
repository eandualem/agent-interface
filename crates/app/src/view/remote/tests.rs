//! Exercise the native worker and profile opener together without using live agents.
use super::*;
use agent_interface_roster::profiles::Profile;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    thread,
};

const WAIT: Duration = Duration::from_secs(8);

fn receive(listener: &UnixListener, route: &str) -> BufReader<UnixStream> {
    let (stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut request = BufReader::new(stream);
    let mut line = String::new();
    request.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), format!("{route} HTTP/1.1"));
    let mut profile = false;
    let mut length = 0;
    loop {
        line.clear();
        assert!(request.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        let header = line.trim_end().to_ascii_lowercase();
        profile |= header == "x-agent-interface-profile-id: fixture-profile";
        if let Some(n) = header.strip_prefix("content-length: ") {
            length = n.parse().unwrap();
        }
    }
    // `/health` names no profile.
    assert_eq!(profile, route != "GET /health");
    if length > 0 {
        let mut body = vec![0; length];
        request.read_exact(&mut body).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["agent"],
            "worker"
        );
    }
    request
}
fn reply(listener: &UnixListener, path: &str, body: &Value) {
    let mut request = receive(listener, path);
    let body = body.to_string();
    write!(
        request.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}
fn command(stream: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn fixture(
    grant: &'static str,
    serve: impl FnOnce(BufReader<UnixStream>) + Send + 'static,
) -> (tempfile::TempDir, Profile, thread::JoinHandle<()>) {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let socket = dir.path().join("api.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let info = json!({"state":"serving","protocol_version":2,"profile_id":"fixture-profile","display_name":"Fixture","instance_id":"instance-a","machine":{"id":"local","name":"Mac"},"home":true,"socket":socket,"tmux_socket":dir.path().join("unused.sock"),"credential_reference":{"type":"socket"}});
    let profile = Profile::parse(&serde_json::to_vec(&info).unwrap()).unwrap();
    let server = thread::spawn(move || {
        let version = agent_interface_roster::profiles::MINIMUM_CORE.to_string();
        reply(&listener, "GET /health", &json!({ "version": version }));
        reply(&listener, "GET /api/profile", &info);
        reply(&listener, "GET /api/profile", &info);
        let mut stream = receive(&listener, "POST /api/terminals/open");
        write!(stream.get_mut(),"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: agent-interface-terminal-v1\r\n\r\n{{\"type\":\"opened\",\"agent\":\"worker\",\"access\":\"{grant}\",\"cols\":80,\"rows\":24}}\n").unwrap();
        reply(&listener, "GET /api/profile", &info);
        serve(stream);
    });
    (dir, profile, server)
}
#[test]
fn saved_remote_attachment_drives_ghostty_with_the_granted_access() {
    for grant in ["type", "watch"] {
        let (resize_checked, end_stream) = mpsc::channel();
        let (dir, profile, server) = fixture(grant, move |mut stream| {
            stream.get_mut().write_all(b"{\"type\":\"output\",\"data_b64\":\"cmVhZHkg4g==\"}\n{\"type\":\"output\",\"data_b64\":\"gqw=\"}\n{\"type\":\"repaint_end\"}\n").unwrap();
            if grant == "type" {
                assert_eq!(
                    command(&mut stream),
                    json!({"type":"input","data_b64":"eA=="})
                );
                assert_eq!(
                    command(&mut stream),
                    json!({"type":"resize","cols":90,"rows":28})
                );
                stream
                    .get_mut()
                    .write_all(b"{\"type\":\"resized\",\"cols\":90,\"rows\":28}\n")
                    .unwrap();
            }
            assert_eq!(command(&mut stream), json!({"type":"pause"}));
            end_stream.recv_timeout(WAIT).unwrap();
            stream
                .get_mut()
                .write_all(b"{\"type\":\"ended\",\"reason\":\"access_ended\"}\n")
                .unwrap();
        });
        let store = agent_interface_store::Store::open_or_create(dir.path()).unwrap();
        let doc = store.load().unwrap();
        let mut model = doc.model().clone();
        model.workspaces[0].profile_id = Some("fixture-profile".into());
        assert!(model.add_tab(Some("worker".into()), "/".into(), true));
        assert!(model.attach(Some(agent_interface_model::Attachment {
            session: "worker".into(),
            source_socket: None,
            remote_profile: Some("fixture-profile".into())
        })));
        let path = dir.path().join("layouts.db");
        let saved = doc.with_model(&model, &path).unwrap();
        let restored =
            agent_interface_store::Document::parse(saved.raw_json().into(), &path).unwrap();
        assert_eq!(restored.model().pane(), model.pane());
        // A previous version retains unknown fields. Its known local
        // attachment and later chooser must both retire the stream target.
        let mut older: Value = serde_json::from_str(saved.raw_json()).unwrap();
        let tree = &mut older["workspaces"][0]["tabs"][0]["tree"];
        assert_eq!(tree["agent"], "worker");
        assert_eq!(tree["source_socket"], "/");
        tree["source_socket"] = json!("/tmp/fixture-local.sock");
        let replaced = agent_interface_store::Document::parse(older.to_string(), &path).unwrap();
        assert!(
            replaced
                .model()
                .pane()
                .unwrap()
                .attachment
                .as_ref()
                .unwrap()
                .remote_profile
                .is_none()
        );
        let tree = &mut older["workspaces"][0]["tabs"][0]["tree"];
        tree.as_object_mut().unwrap().remove("source_socket");
        tree["agent"] = Value::Null;
        tree["empty"] = json!(true);
        let cleared = agent_interface_store::Document::parse(older.to_string(), &path).unwrap();
        assert!(cleared.model().pane().unwrap().empty);
        assert!(cleared.model().pane().unwrap().attachment.is_none());
        let attachment = restored
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap();
        let connection = profile.connect().unwrap();
        let (stream, writer, close) = connection.open_terminal(&attachment.session).unwrap();
        let (wake, woken) = mpsc::channel();
        let remote = Remote::start(stream, writer, close, move || {
            let _ = wake.send(());
        })
        .unwrap();
        woken.recv_timeout(WAIT).unwrap();
        let update = remote.take_update().unwrap();
        let screen = &update.screens[0].1;
        let row: String = (0..screen.cols())
            .filter_map(|col| screen.cell(0, col).map(|(text, _)| text))
            .collect();
        assert!(row.starts_with("ready €"), "{row}");
        let input = remote.send_reserved_input(PANE, Input::Paste("x".into()), None);
        assert_eq!(input.is_ok(), grant == "type");
        if grant == "watch" {
            let err = remote
                .send_reserved_input(PANE, Input::Paste("x".repeat(8 * 1024 * 1024 + 64)), None)
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
        remote.set_size(90, 28).unwrap();
        if grant == "type" {
            loop {
                woken.recv_timeout(WAIT).unwrap();
                if remote.take_update().is_some_and(|u| u.layout[0].cols == 90) {
                    break;
                }
            }
        }
        remote.set_visible(false);
        assert!(remote.set_size(0, 24).is_err());
        remote.set_size(100, 30).unwrap();
        assert!(remote.state.lock().unwrap().paused);
        resize_checked.send(()).unwrap();
        while !remote.is_finished() {
            woken.recv_timeout(WAIT).unwrap();
        }
        assert_eq!(
            remote.failure().as_deref(),
            Some("Remote terminal access ended")
        );
        let mut detached = restored.model().clone();
        assert!(detached.detach_pane());
        assert!(
            !restored
                .with_model(&detached, &path)
                .unwrap()
                .raw_json()
                .contains("remote_profile")
        );
        server.join().unwrap();
    }
}

#[test]
fn a_stalled_repaint_ends_the_view_and_detaches_the_socket() {
    let (_dir, profile, server) = fixture("type", |mut stream| {
        stream
            .get_mut()
            .set_read_timeout(Some(REPAINT_TIMEOUT + WAIT))
            .unwrap();
        let mut byte = [0; 1];
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    });
    let (stream, writer, close) = profile.connect().unwrap().open_terminal("worker").unwrap();
    let (wake, done) = mpsc::channel();
    let view = Remote::start(stream, writer, close, move || {
        let _ = wake.send(());
    })
    .unwrap();
    done.recv_timeout(REPAINT_TIMEOUT + WAIT).unwrap();
    assert_eq!(
        view.failure().as_deref(),
        Some("Remote terminal repaint timed out")
    );
    server.join().unwrap();
}

#[test]
fn large_remote_paste_over_8_mib_streams_with_echo_ordering_and_place_guard() {
    use agent_interface_term::input::KeyPress;
    use base64::{Engine, engine::general_purpose::STANDARD};

    let (enable_tx, enable_rx) = mpsc::channel();
    let (mid_paste_tx, mid_paste_rx) = mpsc::channel();
    let (resize_sent_tx, resize_sent_rx) = mpsc::channel();
    let (received_tx, received_rx) = mpsc::channel();
    let (_dir, profile, server) = fixture("type", move |mut stream| {
        stream.get_mut().set_write_timeout(Some(WAIT)).unwrap();
        stream
            .get_mut()
            .write_all(
                b"{\"type\":\"output\",\"data_b64\":\"cmVhZHk=\"}\n{\"type\":\"repaint_end\"}\n",
            )
            .unwrap();
        enable_rx.recv_timeout(WAIT).unwrap();
        let enable = json!({
            "type": "output",
            "data_b64": STANDARD.encode(b"\x1b[?2004h\r\nbracketed")
        });
        writeln!(stream.get_mut(), "{enable}").unwrap();

        let burst_frame = format!(
            "{{\"type\":\"output\",\"data_b64\":\"{}\"}}\n",
            STANDARD.encode(vec![b'b'; 32 * 1024])
        );
        let mut received = Vec::new();
        let mut pressured = false;
        let mut saw_resize = false;
        loop {
            let cmd = command(&mut stream);
            match cmd["type"].as_str() {
                Some("input") => {
                    let b64 = cmd["data_b64"].as_str().unwrap();
                    received.extend_from_slice(&STANDARD.decode(b64).unwrap());
                    if !pressured && received.len() > 32 * 1024 {
                        pressured = true;
                        let _ = mid_paste_tx.send(());
                        resize_sent_rx.recv_timeout(WAIT).unwrap();
                        // Before reading more input, write >32 frames and >1 MiB
                        // so both the 32-slot channel and socket buffers must be
                        // drained by the grid worker while paste + resize write.
                        for _ in 0..48 {
                            stream.get_mut().write_all(burst_frame.as_bytes()).unwrap();
                        }
                    }
                    // Echo every chunk back on the same socket to verify the
                    // grid worker drains output without write/read deadlock.
                    writeln!(
                        stream.get_mut(),
                        "{{\"type\":\"output\",\"data_b64\":\"{b64}\"}}"
                    )
                    .unwrap();
                }
                Some("resize") => {
                    assert_eq!(cmd, json!({"type": "resize", "cols": 90, "rows": 28}));
                    assert!(
                        !received.windows(6).any(|w| w == b"\x1b[201~"),
                        "resize must arrive before the closing paste bracket"
                    );
                    saw_resize = true;
                    stream
                        .get_mut()
                        .write_all(b"{\"type\":\"resized\",\"cols\":90,\"rows\":28}\n")
                        .unwrap();
                }
                Some("pause") => break,
                other => panic!("unexpected remote command: {other:?}"),
            }
        }
        stream
            .get_mut()
            .write_all(b"{\"type\":\"ended\",\"reason\":\"access_ended\"}\n")
            .unwrap();
        let _ = received_tx.send((received, saw_resize));
    });

    let (stream, writer, close) = profile.connect().unwrap().open_terminal("worker").unwrap();
    let (wake, woken) = mpsc::channel();
    let remote = Arc::new(
        Remote::start(stream, writer, close, move || {
            let _ = wake.send(());
        })
        .unwrap(),
    );
    woken.recv_timeout(WAIT).unwrap();
    let _ = remote.take_update();

    // Unbracketed multiline Place is refused before writing anything.
    let refused = remote
        .send_reserved_input(PANE, Input::Place("first\nsecond".into()), None)
        .unwrap_err();
    assert!(refused.to_string().contains("The note was not dropped"));

    // Enable bracketed paste and wait until the terminal observes it.
    enable_tx.send(()).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        woken
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if let Some(update) = remote.take_update() {
            let screen = &update.screens[0].1;
            let row1: String = (0..screen.cols())
                .filter_map(|col| screen.cell(1, col).map(|(text, _)| text))
                .collect();
            if row1.starts_with("bracketed") {
                break;
            }
        }
    }

    let key = |ch: &str| {
        Input::Key(KeyPress {
            key: ch.into(),
            text: Some(ch.into()),
            ..Default::default()
        })
    };
    let body_len = 8 * 1024 * 1024;
    let mut payload = String::with_capacity(body_len + 64);
    payload.push_str("START\n€😀");
    payload.extend(std::iter::repeat_n('a', body_len));
    payload.push_str("END\x1b[201~\0");

    let sender = Arc::clone(&remote);
    let pasting = thread::spawn(move || {
        sender.send_reserved_input(PANE, key("["), None).unwrap();
        sender
            .send_reserved_input(PANE, Input::Paste(payload), None)
            .unwrap();
        sender.send_reserved_input(PANE, key("]"), None).unwrap();
    });

    // Trigger a resize mid-paste, then let the peer push a 48-frame (1.5 MiB)
    // burst before consuming more input, proving grid progress under pressure.
    mid_paste_rx.recv_timeout(WAIT).unwrap();
    remote.set_size(90, 28).unwrap();
    resize_sent_tx.send(()).unwrap();
    pasting.join().unwrap();

    // Confirm the resized layout reached the grid worker before pausing.
    let resize_deadline = Instant::now() + WAIT;
    loop {
        if remote.take_update().is_some_and(|u| u.layout[0].cols == 90) {
            break;
        }
        woken
            .recv_timeout(resize_deadline.saturating_duration_since(Instant::now()))
            .unwrap();
    }
    remote.set_visible(false);

    while !remote.is_finished() {
        woken.recv_timeout(WAIT).unwrap();
    }
    server.join().unwrap();

    let (received, saw_resize) = received_rx.recv().unwrap();
    assert!(saw_resize);
    let prefix = b"[\x1b[200~START\n\xe2\x82\xac\xf0\x9f\x98\x80";
    let suffix = b"END [201~ \x1b[201~]";
    assert!(received.starts_with(prefix));
    assert!(received.ends_with(suffix));
    assert_eq!(received.len(), prefix.len() + body_len + suffix.len());
    assert_eq!(
        received.windows(6).filter(|w| *w == b"\x1b[200~").count(),
        1
    );
    assert_eq!(
        received.windows(6).filter(|w| *w == b"\x1b[201~").count(),
        1
    );
}

#[test]
fn closing_remote_cancels_in_flight_large_paste() {
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let (_dir, profile, server) = fixture("type", move |mut stream| {
        stream
            .get_mut()
            .write_all(b"{\"type\":\"repaint_end\"}\n")
            .unwrap();
        let first = command(&mut stream);
        assert_eq!(first["type"], "input");
        let _ = started_tx.send(());
        // Stop reading so the OS socket buffer fills and stalls the paste.
        let _ = done_rx.recv_timeout(WAIT);
    });

    let (stream, writer, close) = profile.connect().unwrap().open_terminal("worker").unwrap();
    let (wake, woken) = mpsc::channel();
    let remote = Arc::new(
        Remote::start(stream, writer, close, move || {
            let _ = wake.send(());
        })
        .unwrap(),
    );
    woken.recv_timeout(WAIT).unwrap();

    let sender = Arc::clone(&remote);
    let (paste_tx, paste_rx) = mpsc::channel();
    let pasting = thread::spawn(move || {
        let result =
            sender.send_reserved_input(PANE, Input::Paste("x".repeat(9 * 1024 * 1024)), None);
        let _ = paste_tx.send(result);
    });

    started_rx.recv_timeout(WAIT).unwrap();
    remote.shutdown();
    assert!(paste_rx.recv_timeout(WAIT).unwrap().is_err());
    assert!(
        remote
            .send_reserved_input(PANE, Input::Paste("after".into()), None)
            .is_err()
    );
    pasting.join().unwrap();
    let _ = done_tx.send(());
    server.join().unwrap();
}
