//! Output boundaries shared by the app and fidelity harness.

use agent_interface_term::{Error, Terminal};

/// Feed output until pending wrap requires a new tmux snapshot. Return the
/// number of bytes fed and whether a capture is needed; the remainder must not
/// be streamed into this terminal. Check before control bytes because a cursor
/// edit can clear pending wrap inside a single output event.
///
/// At the right margin tmux keeps its cursor one column past the last, where
/// the engine keeps it on the last column waiting to wrap. Output that does
/// not depend on that column ends in the same place in both, so it streams
/// on; only other output, such as a backspace or a relative cursor move,
/// needs the snapshot. A full-width line followed by a carriage return, as a
/// program redrawing a bordered prompt writes, keeps streaming. With
/// autowrap off, the two differ at the margin, so any output reaching it
/// needs the snapshot.
pub(crate) fn write_until_wrap(
    terminal: &mut Terminal,
    bytes: &[u8],
) -> Result<(usize, bool), Error> {
    if bytes.is_empty() {
        return Ok((0, false));
    }
    let mut fed = 0;
    let mut waiting = if terminal.in_ground() {
        let state = terminal.stream_state()?;
        if state.cols > 0
            && state.col < state.cols
            && state.autowrap
            && !state.insert
            && !state.left_right_margin
            && !state.linefeed_mode
        {
            let advanced = scan_ground_safe(
                bytes,
                usize::from(state.cols),
                usize::from(state.col),
                state.pending_wrap,
            );
            if advanced > 0 {
                terminal.write_ground_safe(&bytes[..advanced]);
                fed = advanced;
                if fed == bytes.len() {
                    return Ok((fed, false));
                }
                terminal.cursor_pending_wrap()?
            } else {
                state.pending_wrap
            }
        } else {
            state.pending_wrap
        }
    } else {
        terminal.cursor_pending_wrap()?
    };

    while fed < bytes.len() {
        let remaining = &bytes[fed..];
        if waiting && !same_after_margin(terminal, remaining)? {
            return Ok((fed, true));
        }
        let end = remaining[1..]
            .iter()
            .position(|byte| *byte < 0x20 || *byte == 0x7f)
            .map_or(remaining.len(), |index| index + 1);
        let part = &remaining[..end];
        terminal.write_tracked(part);
        fed += end;
        // The engine ends an unfinished character when an escape starts,
        // which can bring its cursor to the margin before tmux's, and the
        // rest of the escape would then pass the check as text.
        let was_waiting = waiting;
        waiting = terminal.cursor_pending_wrap()?;
        if waiting && !was_waiting && (!terminal.autowrap()? || unfinished_escape(part)) {
            return Ok((fed, true));
        }
        // tmux and the engine end an unfinished character differently, so
        // the margin is not shared while one is pending.
        if waiting && unfinished_character(part) {
            return Ok((fed, true));
        }

        if fed < bytes.len() && terminal.in_ground() {
            let state = terminal.stream_state()?;
            waiting = state.pending_wrap;
            if state.cols > 0
                && state.col < state.cols
                && state.autowrap
                && !state.insert
                && !state.left_right_margin
                && !state.linefeed_mode
            {
                let advanced = scan_ground_safe(
                    &bytes[fed..],
                    usize::from(state.cols),
                    usize::from(state.col),
                    waiting,
                );
                if advanced > 0 {
                    terminal.write_ground_safe(&bytes[fed..fed + advanced]);
                    fed += advanced;
                    if fed == bytes.len() {
                        return Ok((fed, false));
                    }
                    waiting = terminal.cursor_pending_wrap()?;
                }
            }
        }
    }
    Ok((fed, false))
}

/// Scans the longest prefix of `bytes` that stays in VT ground state without
/// changing terminal modes or crossing a pending-wrap capture boundary.
fn scan_ground_safe(bytes: &[u8], cols: usize, mut col: usize, mut waiting: bool) -> usize {
    let mut i = 0;
    let len = bytes.len();
    while i < len {
        let byte = bytes[i];
        if (0x20..=0x7e).contains(&byte) {
            let start = i;
            i += 1;
            while i < len && (0x20..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            let run = i - start;
            let start_col = if waiting { 0 } else { col };
            let end = start_col + run;
            let (next_col, next_waiting) = if end < cols {
                (end, false)
            } else {
                let rem = (end - 1) % cols;
                if rem + 1 == cols {
                    (cols - 1, true)
                } else {
                    (rem + 1, false)
                }
            };
            // If this printable run reaches the right margin and is followed
            // directly by UTF-8 bytes without a control separator, the slow
            // path treats the run and UTF-8 bytes as a single part. Stop
            // before the run so the slow path observes the exact same boundary.
            if next_waiting && bytes.get(i).is_some_and(|&b| b >= 0x80) {
                i = start;
                break;
            }
            col = next_col;
            waiting = next_waiting;
        } else if byte == b'\r' {
            col = 0;
            waiting = false;
            i += 1;
        } else if byte == b'\n' {
            if waiting {
                break;
            }
            i += 1;
        } else if byte == 0x1b {
            if i + 2 >= len || bytes[i + 1] != b'[' {
                break;
            }
            let mut j = i + 2;
            while j < len && (bytes[j].is_ascii_digit() || matches!(bytes[j], b';' | b':')) {
                j += 1;
            }
            if j >= len || bytes[j] != b'm' {
                break;
            }
            let next = j + 1;
            // At the right margin, SGR followed directly by a non-ASCII byte
            // (e.g. a combining mark) must stop before the SGR to match
            // `same_after_margin`.
            if waiting && bytes.get(next).is_some_and(|&b| b >= 0x80) {
                break;
            }
            i = next;
        } else {
            break;
        }
    }
    i
}

/// Whether `output`, arriving with the cursor waiting to wrap, leaves tmux
/// and the engine at the same place: a carriage return, an absolute cursor
/// position (CUP) with at most a row and a column, a colour or attribute
/// change (SGR), which leaves the cursor waiting, followed by output that is
/// itself one of these, or printable ASCII outside insert mode, which wraps
/// to the next line in both.
fn same_after_margin(terminal: &Terminal, output: &[u8]) -> Result<bool, Error> {
    if !terminal.autowrap()? {
        return Ok(false);
    }
    Ok(match output {
        [b'\r', ..] => true,
        [byte, ..] if (0x20..0x7f).contains(byte) => !terminal.insert_mode()?,
        [0x1b, b'[', rest @ ..] => {
            let length = rest
                .iter()
                .take_while(|byte| byte.is_ascii_digit() || matches!(byte, b';' | b':'))
                .count();
            let params = &rest[..length];
            match rest.get(length) {
                // Text in the same part follows at once; a control byte
                // starts the next part, which is checked in turn.
                Some(b'm') => match rest.get(length + 1) {
                    None => true,
                    Some(byte) if *byte < 0x20 || *byte == 0x7f => true,
                    Some(_) => same_after_margin(terminal, &rest[length + 1..])?,
                },
                // tmux reads a row and a column from more parameters, where
                // the engine ignores the sequence.
                Some(b'H' | b'f') => {
                    !params.contains(&b':') && params.iter().filter(|b| **b == b';').count() <= 1
                }
                _ => false,
            }
        }
        _ => false,
    })
}

/// Whether `part` ends inside a UTF-8 character.
fn unfinished_character(part: &[u8]) -> bool {
    let tail = &part[part.len().saturating_sub(3)..];
    tail.iter().rev().enumerate().any(|(back, byte)| {
        let needed = match byte {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => return false,
        };
        back + 1 < needed
    })
}

/// Whether `part`, which starts with an escape, ends before the escape does.
fn unfinished_escape(part: &[u8]) -> bool {
    match part {
        [0x1b] => true,
        [0x1b, b'[', rest @ ..] => !rest.iter().any(|byte| (0x40..=0x7e).contains(byte)),
        // A string, such as a title, ends with a control byte, which starts
        // the next part.
        [0x1b, b']' | b'P' | b'_' | b'^' | b'X', ..] => true,
        [0x1b, rest @ ..] => rest.iter().all(|byte| (0x20..=0x2f).contains(byte)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_margin() -> Terminal {
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        terminal.write_tracked(b"abcd");
        assert!(terminal.cursor_pending_wrap().unwrap());
        terminal
    }

    #[test]
    fn output_that_ends_alike_at_the_margin_keeps_streaming() {
        for next in [
            &b"\r\nx"[..],
            b"\x1b[2;1Hx",
            b"\x1b[Hx",
            b"\x1b[fx",
            b"ef",
            b"\x1b[39m\x1b[38:5:1m\r\nx",
        ] {
            let mut terminal = at_margin();
            assert_eq!(
                write_until_wrap(&mut terminal, next).unwrap(),
                (next.len(), false),
                "{next:?}"
            );
        }
        // A full-width line streams on when the carriage return follows it
        // in the same output.
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        assert_eq!(
            write_until_wrap(&mut terminal, b"abcd\r\nef").unwrap(),
            (8, false)
        );
    }

    #[test]
    fn output_that_depends_on_the_margin_column_needs_a_snapshot() {
        for next in [
            &b"\x08x"[..],
            b"\nx",
            b"\x1b[Kx",
            b"\x1b[2Dx",
            b"\x1b[?25l",
            b"\x1b",
        ] {
            let mut terminal = at_margin();
            assert_eq!(
                write_until_wrap(&mut terminal, next).unwrap(),
                (0, true),
                "{next:?}"
            );
        }
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        assert_eq!(
            write_until_wrap(&mut terminal, b"abcd\x08x").unwrap(),
            (4, true)
        );
    }

    #[test]
    fn output_the_engine_and_tmux_read_differently_at_the_margin_needs_a_snapshot() {
        // tmux takes a row and a column from a longer position.
        for next in [&b"\x1b[1;1;1Hx"[..], b"\x1b[1:1Hx"] {
            let mut terminal = at_margin();
            assert_eq!(write_until_wrap(&mut terminal, next).unwrap(), (0, true));
        }
        // In insert mode tmux inserts before wrapping, also after a colour.
        for next in [&b"x"[..], b"\x1b[31mx"] {
            let mut terminal = Terminal::new(4, 3, 10).unwrap();
            terminal.write(b"\x1b[4habcd");
            assert_eq!(write_until_wrap(&mut terminal, next).unwrap(), (0, true));
        }
        // A combining mark after a colour joins the last column's character.
        let mut terminal = at_margin();
        assert_eq!(
            write_until_wrap(&mut terminal, "\x1b[31m\u{301}".as_bytes()).unwrap(),
            (0, true)
        );
        // Without autowrap the cursor stays on the last column in tmux.
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        assert_eq!(
            write_until_wrap(&mut terminal, b"\x1b[?7labcd").unwrap(),
            (9, true)
        );
        // A character left unfinished at the margin, its rest in later output.
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        assert_eq!(
            write_until_wrap(&mut terminal, b"abcd\xc2").unwrap(),
            (5, true)
        );
        // An escape that ends an unfinished character, cut off by the end of
        // the output.
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        assert_eq!(
            write_until_wrap(&mut terminal, b"abc\xc2\x1b").unwrap(),
            (5, true)
        );
    }

    fn write_until_wrap_slow(
        terminal: &mut Terminal,
        bytes: &[u8],
    ) -> Result<(usize, bool), Error> {
        let mut fed = 0;
        let mut waiting = terminal.cursor_pending_wrap()?;
        while fed < bytes.len() {
            let remaining = &bytes[fed..];
            if waiting && !same_after_margin(terminal, remaining)? {
                return Ok((fed, true));
            }
            let end = remaining[1..]
                .iter()
                .position(|byte| *byte < 0x20 || *byte == 0x7f)
                .map_or(remaining.len(), |index| index + 1);
            let part = &remaining[..end];
            terminal.write(part);
            fed += end;
            let was_waiting = waiting;
            waiting = terminal.cursor_pending_wrap()?;
            if waiting && !was_waiting && (!terminal.autowrap()? || unfinished_escape(part)) {
                return Ok((fed, true));
            }
            if waiting && unfinished_character(part) {
                return Ok((fed, true));
            }
        }
        Ok((fed, false))
    }

    #[test]
    fn fast_path_matches_slow_oracle_across_modes_wraps_and_splits() {
        use agent_interface_term::Screen;

        let cases: &[(&str, u16, u16, &[&[u8]])] = &[
            ("plain_wrap", 4, 4, &[b"abcdefghij\r\nxy\r\nabcd\r\n12345"]),
            ("single_col", 1, 4, &[b"abc\r\nde", b"f\n"]),
            (
                "sgr_and_wrap",
                6,
                4,
                &[
                    b"\x1b[1;38;2;10;20;30mhello!\x1b[m\r\n\x1b[38:5:208m123456\x1b[0m\r\nnext",
                    b"\x1b[31mabcdef\x1b[0m\n",
                ],
            ),
            (
                "sgr_combining_at_margin",
                4,
                3,
                &[b"abcd", "\x1b[31m\u{301}z".as_bytes()],
            ),
            (
                "sgr_chain_combining_at_margin",
                4,
                3,
                &[b"abcd", "\x1b[31m\x1b[1m\u{301}".as_bytes()],
            ),
            ("autowrap_off", 4, 3, &[b"\x1b[?7labcd", b"efgh\r\nij"]),
            ("insert_mode", 4, 3, &[b"\x1b[4habcd", b"ef"]),
            ("declrmm", 8, 3, &[b"\x1b[?69h\x1b[1;4sabcdef\r\n123456"]),
            ("lnm_mode", 6, 3, &[b"\x1b[20hab\ncd\nefghij\n"]),
            (
                "split_utf8",
                5,
                3,
                &[b"abc\xc3", b"\xa9def", "界\r\n".as_bytes()],
            ),
            (
                "margin_followed_by_utf8_complete_and_partial",
                4,
                3,
                &[b"hello\r\nabcd\xc3\xa9z", b"abcd\xcc\x81", b"abcd\xc2"],
            ),
            (
                "split_sgr_escape",
                5,
                3,
                &[b"ab\x1b[3", b"1mcd\x1b[", b"mefgh\r\n"],
            ),
            (
                "split_rename_and_osc",
                6,
                3,
                &[b"ab\x1bkwin", b"name\x1b\\cd\x1b]0;ti", b"tle\x07ef\r\n"],
            ),
            (
                "split_non_sgr_csi_mode",
                6,
                3,
                &[b"ab\x1b[?200", b"4hcd\x1b[2;1Hxy"],
            ),
            (
                "controls_and_del_mixed",
                5,
                3,
                &[b"ab\x08cd\x7fe\x10f\x18g\r\n12345\x08"],
            ),
        ];

        for &(label, cols, rows, chunks) in cases {
            let mut fast = Terminal::new(cols, rows, 16).unwrap();
            let mut slow = Terminal::new(cols, rows, 16).unwrap();
            let mut fast_screen = Screen::default();
            let mut slow_screen = Screen::default();

            for (idx, chunk) in chunks.iter().enumerate() {
                let f = write_until_wrap(&mut fast, chunk).unwrap();
                let s = write_until_wrap_slow(&mut slow, chunk).unwrap();
                assert_eq!(f, s, "{label} chunk {idx} return mismatch");
                assert_eq!(
                    fast.cursor().unwrap(),
                    slow.cursor().unwrap(),
                    "{label} chunk {idx} cursor mismatch"
                );
                assert_eq!(
                    fast.cursor_pending_wrap().unwrap(),
                    slow.cursor_pending_wrap().unwrap(),
                    "{label} chunk {idx} pending_wrap mismatch"
                );
                fast.read_screen(&mut fast_screen).unwrap();
                slow.read_screen(&mut slow_screen).unwrap();
                assert_eq!(
                    fast_screen, slow_screen,
                    "{label} chunk {idx} screen mismatch"
                );
                if f.1 {
                    break;
                }
            }
        }
    }
}
