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
        profile |= header == "x-backbone-profile-id: fixture-profile";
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
        let version = agent_interface_roster::profiles::MINIMUM_BACKBONE.to_string();
        reply(&listener, "GET /health", &json!({ "version": version }));
        reply(&listener, "GET /api/profile", &info);
        reply(&listener, "GET /api/profile", &info);
        let mut stream = receive(&listener, "POST /api/terminals/open");
        write!(stream.get_mut(),"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: backbone-terminal-v1\r\n\r\n{{\"type\":\"opened\",\"agent\":\"worker\",\"access\":\"{grant}\",\"cols\":80,\"rows\":24}}\n").unwrap();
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
        assert!(model.attach(Some(agent_interface_core::Attachment {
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
fn final_frames_survive_a_viewport_write_to_a_closed_peer() {
    let (_dir, profile, server) = fixture("type", |mut stream| {
        stream
            .get_mut()
            .write_all(
                b"{\"type\":\"repaint_end\"}\n{\"type\":\"ended\",\"reason\":\"process_exited\"}\n",
            )
            .unwrap();
    });
    let (mut stream, writer, _close) = profile.connect().unwrap().open_terminal("worker").unwrap();
    server.join().unwrap();
    let state = Mutex::new(State {
        paused: true,
        ..State::default()
    });
    let (tx, rx) = mpsc::sync_channel(3);
    tx.send(Work::Wire(stream.read())).unwrap();
    tx.send(Work::Wire(stream.read())).unwrap();
    assert_eq!(
        run(rx, writer, (80, 24), Access::Type, &state, &|| {}).unwrap(),
        "Remote agent process exited"
    );
}

#[test]
fn an_abrupt_close_reads_as_a_lost_connection() {
    // The service closes the socket without an ended frame.
    let (_dir, profile, server) = fixture("type", |mut stream| {
        stream
            .get_mut()
            .write_all(b"{\"type\":\"repaint_end\"}\n")
            .unwrap();
    });
    let (stream, writer, close) = profile.connect().unwrap().open_terminal("worker").unwrap();
    server.join().unwrap();
    let (wake, woken) = mpsc::channel();
    let view = Remote::start(stream, writer, close, move || {
        let _ = wake.send(());
    })
    .unwrap();
    while !view.is_finished() {
        woken.recv_timeout(WAIT).unwrap();
    }
    assert_eq!(view.failure().as_deref(), Some(CONNECTION_LOST));
}

#[test]
fn refused_inputs_do_not_dirty_or_wake_while_accepted_scroll_and_write_failure_still_publish() {
    use agent_interface_term::input::Scroll;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Watch-only refused input produces PermissionDenied and zero wakes.
    //    The program tracks the mouse, yet the watcher's mouse stays local.
    {
        let (_dir, profile, server) = fixture("watch", |mut stream| {
            let lines = (0..40).map(|i| format!("line-{i}\r\n")).collect::<String>();
            let b64 = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{lines}\x1b[?1000h"),
            );
            let frame = format!(
                "{{\"type\":\"output\",\"data_b64\":\"{b64}\"}}\n{{\"type\":\"repaint_end\"}}\n"
            );
            stream.get_mut().write_all(frame.as_bytes()).unwrap();
            let _ = stream
                .get_mut()
                .set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 64];
            let _ = stream.read(&mut buf);
        });
        let (mut stream, writer, _close) =
            profile.connect().unwrap().open_terminal("worker").unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_bg = Arc::clone(&wakes);
        let state_bg = Arc::clone(&state);
        let (tx, rx) = mpsc::sync_channel(16);
        let worker = thread::spawn(move || {
            run(rx, writer, (80, 24), Access::Watch, &state_bg, &move || {
                wakes_bg.fetch_add(1, Ordering::Relaxed);
            })
        });
        tx.send(Work::Wire(stream.read())).unwrap();
        tx.send(Work::Wire(stream.read())).unwrap();
        let deadline = Instant::now() + WAIT;
        while wakes.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        let shown = state.lock().unwrap().latest.take().unwrap();
        assert!(!shown.screens[0].1.mouse_input());
        assert!(shown.screens[0].1.cursor_in_viewport());
        // Clicks are taken and sent nowhere; the wheel scrolls the history.
        let wakes_before_scroll = wakes.load(Ordering::Relaxed);
        let pointer = agent_interface_term::input::Pointer::default();
        for kept in [
            Input::Click(pointer, agent_interface_term::input::Button::Left),
            Input::Wheel(pointer, -10),
        ] {
            let (rtx, rrx) = mpsc::channel();
            tx.send(Work::Input(kept, rtx)).unwrap();
            rrx.recv().unwrap().unwrap();
        }
        let deadline = Instant::now() + WAIT;
        let scrolled = loop {
            if let Some(update) = state.lock().unwrap().latest.take() {
                break update;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        assert!(!scrolled.screens[0].1.cursor_in_viewport());
        assert!(!scrolled.screens[0].1.mouse_input());
        // The frame is stored before its wake: count that wake first.
        while wakes.load(Ordering::Relaxed) == wakes_before_scroll && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(wakes.load(Ordering::Relaxed) > wakes_before_scroll);
        let wakes_before = wakes.load(Ordering::Relaxed);
        for _ in 0..50 {
            let (rtx, rrx) = mpsc::channel();
            tx.send(Work::Input(Input::Paste("x".into()), rtx)).unwrap();
            let err = rrx.recv().unwrap().unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
        thread::sleep(Duration::from_millis(25));
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_before);
        assert!(state.lock().unwrap().latest.is_none());
        drop(tx);
        let _ = worker.join().unwrap();
        let _ = server.join();
    }

    // 2. Scrolled-up Type terminal where writer fails on input STILL publishes the
    //    scroll-to-bottom viewport change, and subsequent post-write-failure refusals
    //    do NOT trigger extra wakes.
    {
        let (_dir, profile, server) = fixture("type", |mut stream| {
            // Emit 40 lines so the terminal has scrollback, then end repaint and close the peer
            // so the next writer.input() fails with BrokenPipe.
            let lines = (0..40).map(|i| format!("line-{i}\r\n")).collect::<String>();
            let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, lines);
            let frame = format!(
                "{{\"type\":\"output\",\"data_b64\":\"{b64}\"}}\n{{\"type\":\"repaint_end\"}}\n"
            );
            stream.get_mut().write_all(frame.as_bytes()).unwrap();
        });
        let (mut stream, writer, _close) =
            profile.connect().unwrap().open_terminal("worker").unwrap();
        server.join().unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_bg = Arc::clone(&wakes);
        let state_bg = Arc::clone(&state);
        let (tx, rx) = mpsc::sync_channel(16);
        let worker = thread::spawn(move || {
            run(rx, writer, (80, 24), Access::Type, &state_bg, &move || {
                wakes_bg.fetch_add(1, Ordering::Relaxed);
            })
        });
        tx.send(Work::Wire(stream.read())).unwrap();
        tx.send(Work::Wire(stream.read())).unwrap();
        let deadline = Instant::now() + WAIT;
        while wakes.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        let _ = state.lock().unwrap().latest.take();
        // Scroll up first, pairing the consumed frame with its wake callback
        // so the scroll wake cannot race with the snap-to-bottom check below.
        let wakes_before_scroll = wakes.load(Ordering::Relaxed);
        let (rtx, rrx) = mpsc::channel();
        tx.send(Work::Input(Input::Scroll(Scroll::Top), rtx))
            .unwrap();
        rrx.recv().unwrap().unwrap();
        let deadline = Instant::now() + WAIT;
        let scrolled = loop {
            if let Some(update) = state.lock().unwrap().latest.take() {
                break update;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        assert!(!scrolled.screens[0].1.cursor_in_viewport());
        while wakes.load(Ordering::Relaxed) == wakes_before_scroll && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(wakes.load(Ordering::Relaxed) > wakes_before_scroll);

        // Now send Paste while peer is closed: writer.input fails, yet encode_input
        // already scrolled to bottom so a publish MUST still happen.
        let wakes_before_snap = wakes.load(Ordering::Relaxed);
        let (rtx, rrx) = mpsc::channel();
        tx.send(Work::Input(Input::Paste("x".into()), rtx)).unwrap();
        assert!(rrx.recv().unwrap().is_err());
        let deadline = Instant::now() + WAIT;
        let snapped = loop {
            if let Some(update) = state.lock().unwrap().latest.take() {
                break update;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        assert!(snapped.screens[0].1.cursor_in_viewport());
        // Wait for the legitimate wake from `snapped` before asserting zero
        // subsequent wakes on refused inputs.
        while wakes.load(Ordering::Relaxed) == wakes_before_snap && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(wakes.load(Ordering::Relaxed) > wakes_before_snap);

        // Subsequent refused inputs after write_failure must NOT wake or publish again.
        let wakes_after = wakes.load(Ordering::Relaxed);
        for _ in 0..20 {
            let (rtx, rrx) = mpsc::channel();
            tx.send(Work::Input(Input::Paste("y".into()), rtx)).unwrap();
            let err = rrx.recv().unwrap().unwrap_err();
            assert_eq!(err.to_string(), "Remote terminal stopped accepting input");
        }
        thread::sleep(Duration::from_millis(25));
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_after);
        assert!(state.lock().unwrap().latest.is_none());
        drop(tx);
        let _ = worker.join();
    }
}

#[test]
fn hidden_remote_with_full_slot_wakes_on_end_and_delivers_final_frame() {
    let (send_end, end_now) = mpsc::channel();
    let (_dir, profile, server) = fixture("type", move |mut stream| {
        let initial = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "STALE_REMOTE_SLOT_A\r\n",
        );
        stream
            .get_mut()
            .write_all(
                format!(
                    "{{\"type\":\"output\",\"data_b64\":\"{initial}\"}}\n{{\"type\":\"repaint_end\"}}\n"
                )
                .as_bytes(),
            )
            .unwrap();
        assert_eq!(command(&mut stream), json!({"type":"pause"}));
        end_now.recv_timeout(WAIT).unwrap();
        let final_b64 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "REMOTE_FINAL_MARKER\r\n",
        );
        stream
            .get_mut()
            .write_all(
                format!(
                    "{{\"type\":\"output\",\"data_b64\":\"{final_b64}\"}}\n{{\"type\":\"ended\",\"reason\":\"process_exited\"}}\n"
                )
                .as_bytes(),
            )
            .unwrap();
    });
    let (stream, writer, close) = profile.connect().unwrap().open_terminal("worker").unwrap();
    let (wake, woken) = mpsc::channel();
    let remote = Remote::start(stream, writer, close, move || {
        let _ = wake.send(());
    })
    .unwrap();

    // Wait for Slot A to fill and intentionally leave it untaken while hiding.
    woken.recv_timeout(WAIT).unwrap();
    assert!(remote.state.lock().unwrap().latest.is_some());
    while woken.try_recv().is_ok() {}

    remote.set_visible(false);
    send_end.send(()).unwrap();

    // Even with Slot A untaken and the view hidden, end must wake unconditionally
    // and replace Slot A with the final frame.
    let mut final_screen: Option<Screen> = None;
    let deadline = Instant::now() + WAIT;
    loop {
        woken
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("hidden remote end did not wake consumer");
        if remote.closed() {
            if let Some(update) = remote.take_update() {
                final_screen = update.screens.into_iter().next().map(|(_, s)| s);
            }
            if remote.is_finished() {
                break;
            }
        }
    }
    let screen = final_screen.expect("remote final frame must be taken before Disconnected");
    let text: String = (0..screen.rows())
        .map(|row| {
            (0..screen.cols())
                .filter_map(|col| screen.cell(row, col).map(|(t, _)| t))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("REMOTE_FINAL_MARKER"), "{text}");
    assert_eq!(remote.failure().as_deref(), Some(PROCESS_EXITED));
    server.join().unwrap();
}
