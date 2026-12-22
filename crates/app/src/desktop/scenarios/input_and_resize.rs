//! Input routing, bracketed-paste safety, and split/window resize scenarios (5-6).
//!
//! Contracts & references: `crates/app/src/view.rs` (paste & key routing),
//! `crates/app/src/panes.rs` (unknown bracketed-paste refusal & tmux resize),
//! `crates/app/src/desktop/split_resize.rs`, and `crates/app/src/desktop/shortcuts.rs`.

use std::time::Instant;

use agent_interface_model::{Attachment, Direction, Node};
use agent_interface_test_support::TmuxServer;
use gpui::{ClipboardItem, Modifiers, MouseButton, TestAppContext, point, px, size};

use super::{
    SCENARIO_TIMEOUT, close_browser, focus_terminal_pane, next_pane_chord, open_browser,
    paste_chord, seed_library, split_current_pane, start_tmux_session, terminal_screen_text,
    type_terminal_command, type_terminal_text, wait_for_browser_loaded, wait_for_save,
    wait_for_sh_prompt_ready, wait_for_terminal_ready, wait_for_terminal_text, wait_until,
};

fn attach_pane_to_session(
    window: gpui::WindowHandle<crate::desktop::Browser>,
    vcx: &mut gpui::VisualTestContext,
    pane_id: &str,
    session: &str,
    socket: &str,
) {
    window
        .update(vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.choose_pane(pane_id));
            assert!(proposed.attach(Some(Attachment {
                remote_profile: None,
                session: session.to_owned(),
                source_socket: Some(socket.to_owned()),
            })));
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("attach pane to session");
    wait_for_save(window, vcx);
}

fn tmux_pane_size(tmux: &TmuxServer, session: &str) -> (u16, u16) {
    let raw = tmux
        .run(&[
            "display-message",
            "-p",
            "-t",
            &format!("={session}:"),
            "#{pane_width} #{pane_height}",
        ])
        .expect("query tmux pane size");
    let mut parts = raw.split_whitespace();
    let cols: u16 = parts.next().unwrap().parse().unwrap();
    let rows: u16 = parts.next().unwrap().parse().unwrap();
    (cols, rows)
}

/// Scenario 5:
/// In a split tab with two live tmux panes, type and single-line paste distinct
/// markers into pane 1, switch focus to pane 2 (NextPane / Cmd-]) and type/paste
/// into pane 2 (each tmux pane & screen receives only its own input); once
/// `ESC[?2004h` is observed in the focused pane, multiline paste sends bracketed-
/// paste framing (`ESC[200~`...`ESC[201~`) only to the focused pane.
/// (Unknown bracketed-paste mode cannot occur on tmux 3.5+ which always reports
/// `#{bracket_paste_flag}` as 0/1; unknown-mode refusal is covered directly in
/// `crates/term/src/restore.rs`.)
#[gpui::test]
fn split_tab_routes_keys_and_paste_only_to_focused_pane(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start private tmux server");
    start_tmux_session(&tmux, "pane-one", "PANE_ONE_BOOT");
    start_tmux_session(&tmux, "pane-two", "PANE_TWO_BOOT");
    let socket = tmux.socket().expect("tmux socket");
    let socket_str = socket.to_string_lossy().into_owned();

    let dir = tempfile::tempdir().expect("library tempdir");
    seed_library(dir.path(), &[("Workspace", None, true)]);
    let (window, mut vcx) =
        open_browser(Some(dir.path().to_path_buf()), Ok(socket.clone()), None, cx);
    wait_for_browser_loaded(window, &mut vcx);

    let pane_1 = window
        .read_with(&vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone()
        })
        .expect("read pane 1");
    let pane_2 = split_current_pane(window, &mut vcx, Direction::Right, true);

    attach_pane_to_session(window, &mut vcx, &pane_1, "pane-one", &socket_str);
    wait_for_terminal_text(window, &mut vcx, &pane_1, "PANE_ONE_BOOT");
    wait_for_sh_prompt_ready(window, &mut vcx, &pane_1);

    attach_pane_to_session(window, &mut vcx, &pane_2, "pane-two", &socket_str);
    wait_for_terminal_text(window, &mut vcx, &pane_2, "PANE_TWO_BOOT");
    wait_for_sh_prompt_ready(window, &mut vcx, &pane_2);

    // Focus pane 1: type + single-line paste distinct markers.
    focus_terminal_pane(window, &mut vcx, &pane_1);
    type_terminal_command(&mut vcx, "printf 'TYPE_%s_111\\n' PANE1");
    wait_for_terminal_text(window, &mut vcx, &pane_1, "TYPE_PANE1_111");

    vcx.write_to_clipboard(ClipboardItem::new_string("PASTE_PANE1_222".into()));
    type_terminal_text(&mut vcx, "printf '%s\\n' ");
    vcx.simulate_keystrokes(paste_chord());
    vcx.simulate_keystrokes("enter");
    wait_for_terminal_text(window, &mut vcx, &pane_1, "PASTE_PANE1_222");

    // Switch focus to pane 2 via real NextPane shortcut (Cmd-] on macOS).
    vcx.simulate_keystrokes(&next_pane_chord());
    vcx.refresh().expect("refresh after NextPane");
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .layout
            .as_ref()
            .and_then(|l| l.model().pane())
            .is_some_and(|leaf| leaf.id == pane_2)
            && browser
                .terminals
                .get(&pane_2)
                .and_then(|t| t.read(cx).terminal_view())
                .is_some_and(|v| v.read(cx).screen_size().is_some())
    });

    // Type + single-line paste distinct markers into pane 2.
    type_terminal_command(&mut vcx, "printf 'TYPE_%s_333\\n' PANE2");
    wait_for_terminal_text(window, &mut vcx, &pane_2, "TYPE_PANE2_333");

    vcx.write_to_clipboard(ClipboardItem::new_string("PASTE_PANE2_444".into()));
    type_terminal_text(&mut vcx, "printf '%s\\n' ");
    vcx.simulate_keystrokes(paste_chord());
    vcx.simulate_keystrokes("enter");
    wait_for_terminal_text(window, &mut vcx, &pane_2, "PASTE_PANE2_444");

    // Verify strict pane isolation on both screens AND full tmux scrollback/history.
    let screen_1 = terminal_screen_text(window, &vcx, &pane_1);
    let screen_2 = terminal_screen_text(window, &vcx, &pane_2);
    let cap_1 = tmux
        .run(&["capture-pane", "-p", "-S", "-", "-t", "=pane-one:"])
        .unwrap();
    let cap_2 = tmux
        .run(&["capture-pane", "-p", "-S", "-", "-t", "=pane-two:"])
        .unwrap();

    assert!(screen_1.contains("TYPE_PANE1_111") && screen_1.contains("PASTE_PANE1_222"));
    assert!(!screen_1.contains("TYPE_PANE2_333") && !screen_1.contains("PASTE_PANE2_444"));
    assert!(cap_1.contains("TYPE_PANE1_111") && cap_1.contains("PASTE_PANE1_222"));
    assert!(!cap_1.contains("TYPE_PANE2_333") && !cap_1.contains("PASTE_PANE2_444"));

    assert!(screen_2.contains("TYPE_PANE2_333") && screen_2.contains("PASTE_PANE2_444"));
    assert!(!screen_2.contains("TYPE_PANE1_111") && !screen_2.contains("PASTE_PANE1_222"));
    assert!(cap_2.contains("TYPE_PANE2_333") && cap_2.contains("PASTE_PANE2_444"));
    assert!(!cap_2.contains("TYPE_PANE1_111") && !cap_2.contains("PASTE_PANE1_222"));

    // Enable bracketed-paste mode (ESC[?2004h) in focused pane 2 and switch it to
    // `cat -v` so ESC[200~ / ESC[201~ framing renders visibly as `^[[200~`...`^[[201~`.
    // Split the ready marker so the wait only matches after printf actually runs,
    // then send a probe line and confirm `cat -v` echoes it back before pasting.
    type_terminal_command(
        &mut vcx,
        "printf '\\033[?2004hBP_%s_666\\n' ARMED; exec cat -v",
    );
    wait_for_terminal_text(window, &mut vcx, &pane_2, "BP_ARMED_666");
    type_terminal_command(&mut vcx, "PROBE_CAT_LIVE");
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let text = terminal_screen_text(window, &vcx, &pane_2);
        if text.matches("PROBE_CAT_LIVE").count() >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "cat -v never echoed probe line on pane 2; screen:\n{text}"
        );
        std::thread::yield_now();
    }

    vcx.write_to_clipboard(ClipboardItem::new_string(
        "MULTILINE_ACCEPTED_X\nMULTILINE_ACCEPTED_Y".into(),
    ));
    vcx.simulate_keystrokes(paste_chord());
    vcx.simulate_keystrokes("enter");
    wait_for_terminal_text(window, &mut vcx, &pane_2, "^[[200~MULTILINE_ACCEPTED_X");
    wait_for_terminal_text(window, &mut vcx, &pane_2, "MULTILINE_ACCEPTED_Y^[[201~");

    let cap_1_after = tmux
        .run(&["capture-pane", "-p", "-S", "-", "-t", "=pane-one:"])
        .unwrap();
    let cap_2_after = tmux
        .run(&["capture-pane", "-p", "-S", "-", "-t", "=pane-two:"])
        .unwrap();
    assert!(cap_2_after.contains("^[[200~MULTILINE_ACCEPTED_X"));
    assert!(cap_2_after.contains("MULTILINE_ACCEPTED_Y^[[201~"));
    assert!(
        !cap_1_after.contains("MULTILINE_ACCEPTED_X")
            && !cap_1_after.contains("MULTILINE_ACCEPTED_Y")
            && !cap_1_after.contains("PROBE_CAT_LIVE"),
        "multiline bracketed paste must route only to focused pane 2; pane 1 full history got:\n{cap_1_after}"
    );
    assert!(
        !cap_2_after.contains("TYPE_PANE1_111") && !cap_2_after.contains("PASTE_PANE1_222"),
        "pane 1 input must never leak into pane 2 full history; pane 2 got:\n{cap_2_after}"
    );

    close_browser(window, &mut vcx);
    drop(tmux);
    drop(dir);
}

/// Scenario 6:
/// In a split tab with real tmux shell panes, drag the split divider and resize
/// the window -> verify tmux reports the new pane cols x rows, `stty size` in the
/// shell agrees, and the terminal screen redraws cleanly without stale rows.
#[gpui::test]
fn split_resize_and_window_resize_reach_tmux(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start private tmux server");
    start_tmux_session(&tmux, "left-pane", "LEFT_READY");
    start_tmux_session(&tmux, "right-pane", "RIGHT_READY");
    let socket = tmux.socket().expect("tmux socket");
    let socket_str = socket.to_string_lossy().into_owned();

    let dir = tempfile::tempdir().expect("library tempdir");
    seed_library(dir.path(), &[("Workspace", None, true)]);
    let (window, mut vcx) =
        open_browser(Some(dir.path().to_path_buf()), Ok(socket.clone()), None, cx);
    wait_for_browser_loaded(window, &mut vcx);

    let left_id = window
        .read_with(&vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone()
        })
        .expect("read left pane id");
    let right_id = split_current_pane(window, &mut vcx, Direction::Right, true);

    attach_pane_to_session(window, &mut vcx, &left_id, "left-pane", &socket_str);
    attach_pane_to_session(window, &mut vcx, &right_id, "right-pane", &socket_str);
    wait_for_terminal_ready(window, &mut vcx, &left_id);
    wait_for_terminal_ready(window, &mut vcx, &right_id);
    wait_for_terminal_text(window, &mut vcx, &left_id, "LEFT_READY");
    wait_for_sh_prompt_ready(window, &mut vcx, &left_id);
    wait_for_terminal_text(window, &mut vcx, &right_id, "RIGHT_READY");
    wait_for_sh_prompt_ready(window, &mut vcx, &right_id);

    // Wait until both panes' tmux sizes match their initial rendered cell grids.
    let wait_tmux_matches_view = |vcx: &mut gpui::VisualTestContext, pane_id: &str, sess: &str| {
        let deadline = Instant::now() + SCENARIO_TIMEOUT;
        loop {
            vcx.run_until_parked();
            let _ = vcx.refresh();
            let view_sz = window
                .read_with(vcx, |browser, cx| {
                    browser
                        .terminals
                        .get(pane_id)
                        .and_then(|t| t.read(cx).terminal_view())
                        .and_then(|v| v.read(cx).screen_size())
                })
                .unwrap();
            let tmux_sz = tmux_pane_size(&tmux, sess);
            if view_sz == Some(tmux_sz) {
                return tmux_sz;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for tmux {sess} ({tmux_sz:?}) to match view ({view_sz:?})"
            );
            std::thread::yield_now();
        }
    };

    let initial_left = wait_tmux_matches_view(&mut vcx, &left_id, "left-pane");
    let initial_right = wait_tmux_matches_view(&mut vcx, &right_id, "right-pane");

    // Drag the split divider to the right by 20% of the split container's width.
    let (split_bounds, initial_ratio) = window
        .read_with(&vcx, |browser, _| {
            let tab = browser.layout.as_ref().unwrap().model().tab().unwrap();
            let Node::Split { id, ratio, .. } = &tab.tree else {
                panic!("expected Split node");
            };
            let bounds = *browser
                .split_bounds
                .borrow()
                .get(id)
                .expect("split bounds painted");
            (bounds, *ratio)
        })
        .expect("read split bounds");

    let start_x = split_bounds.origin.x + split_bounds.size.width * (initial_ratio as f32);
    let mid_y = split_bounds.origin.y + split_bounds.size.height * 0.5;
    let delta_x = split_bounds.size.width * 0.20;
    let start_pt = point(start_x, mid_y);
    let end_pt = point(start_x + delta_x, mid_y);

    vcx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(end_pt, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_up(end_pt, MouseButton::Left, Modifiers::none());
    wait_for_save(window, &mut vcx);

    // Wait for tmux to report wider left pane and narrower right pane.
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let l = tmux_pane_size(&tmux, "left-pane");
        let r = tmux_pane_size(&tmux, "right-pane");
        if l.0 > initial_left.0 && r.0 < initial_right.0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "divider drag did not reach tmux: initial=({initial_left:?}, {initial_right:?}), now=({l:?}, {r:?})"
        );
        std::thread::yield_now();
    }
    let after_drag_left = wait_tmux_matches_view(&mut vcx, &left_id, "left-pane");
    let after_drag_right = wait_tmux_matches_view(&mut vcx, &right_id, "right-pane");
    assert!(after_drag_left.0 > initial_left.0);
    assert!(after_drag_right.0 < initial_right.0);

    // Resize the window smaller and verify BOTH left and right panes shrink in tmux.
    // Still wide enough beside the panel that the right pane's marker below
    // fits on one row.
    vcx.simulate_resize(size(px(938.0), px(480.0)));
    vcx.refresh().expect("refresh after window resize");
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let l = tmux_pane_size(&tmux, "left-pane");
        let r = tmux_pane_size(&tmux, "right-pane");
        if l.0 < after_drag_left.0
            && l.1 < after_drag_left.1
            && r.0 < after_drag_right.0
            && r.1 < after_drag_right.1
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "window resize did not reach both tmux panes: before=({after_drag_left:?}, {after_drag_right:?}), now=({l:?}, {r:?})"
        );
        std::thread::yield_now();
    }
    let final_left = wait_tmux_matches_view(&mut vcx, &left_id, "left-pane");
    let final_right = wait_tmux_matches_view(&mut vcx, &right_id, "right-pane");
    assert!(final_left.0 < after_drag_left.0 && final_left.1 < after_drag_left.1);
    assert!(final_right.0 < after_drag_right.0 && final_right.1 < after_drag_right.1);

    let normalize = |raw: &str| -> Vec<String> {
        let mut lines: Vec<String> = raw.lines().map(|l| l.trim_end().to_owned()).collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    };

    // Verify `stty size` inside BOTH shells agrees with tmux's reported rows x cols
    // (using a finite bounded loop so the shell can never spin) and each screen
    // redraws cleanly against `tmux capture-pane -p` after an explicit final marker.
    for (pane_id, sess, dims, banner, side) in [
        (&left_id, "left-pane", final_left, "LEFT_READY", "LEFT"),
        (&right_id, "right-pane", final_right, "RIGHT_READY", "RIGHT"),
    ] {
        focus_terminal_pane(window, &mut vcx, pane_id);
        let target_stty = format!("{} {}", dims.1, dims.0);
        let expected_marker = format!("STTY={target_stty} FINAL_{side}");
        // Send as an atomic single-line paste so macOS sh's line editor cannot be
        // interrupted mid-keystroke by tmux's debounced SIGWINCH.
        vcx.write_to_clipboard(ClipboardItem::new_string(format!(
            "i=0; while [ \"$i\" -lt 100 ] && [ \"$(stty size)\" != \"{target_stty}\" ]; do i=$((i+1)); /bin/sleep 0.02; done; printf 'S%s=%s F%s_%s\\n' TTY \"$(stty size)\" INAL {side}"
        )));
        vcx.simulate_keystrokes(paste_chord());
        vcx.simulate_keystrokes("enter");
        wait_for_terminal_text(window, &mut vcx, pane_id, &expected_marker);

        // The prompt after the marker can be in tmux before it is on the screen.
        let deadline = Instant::now() + SCENARIO_TIMEOUT;
        let screen_lines = loop {
            vcx.run_until_parked();
            let _ = vcx.refresh();
            let screen_lines = normalize(&terminal_screen_text(window, &vcx, pane_id));
            let tmux_lines = normalize(
                &tmux
                    .run(&["capture-pane", "-p", "-t", &format!("={sess}:")])
                    .expect("capture resized pane"),
            );
            if screen_lines == tmux_lines {
                break screen_lines;
            }
            assert!(
                Instant::now() < deadline,
                "rendered {sess} screen must match tmux capture-pane cleanly after resize: screen={screen_lines:?}, tmux={tmux_lines:?}"
            );
            std::thread::yield_now();
        };
        assert_eq!(
            screen_lines
                .iter()
                .filter(|line| line.contains(banner))
                .count(),
            1,
            "pre-resize marker {banner} in {sess} must appear exactly once: {screen_lines:?}"
        );
    }

    close_browser(window, &mut vcx);
    drop(tmux);
    drop(dir);
}
