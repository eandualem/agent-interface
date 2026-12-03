//! Output boundaries shared by the app and fidelity harness.

use agent_interface_term::{Error, Terminal};

/// Feed output until a margin difference requires a new tmux snapshot. Return the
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
        let written = terminal.write_before_wide_wrap(part)?;
        fed += written;
        if written < end {
            return Ok((fed, true));
        }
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
    }
    Ok((fed, false))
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
        terminal.write(b"abcd");
        assert!(terminal.cursor_pending_wrap().unwrap());
        terminal
    }

    #[test]
    fn overwriting_the_last_column_with_a_wide_character_needs_a_snapshot() {
        for prefix in [&b"abcd\rabc"[..], b"abcd\x1b[1;4H"] {
            for wide in ["界", "🦀"] {
                let output = [prefix, wide.as_bytes()].concat();
                for split in std::iter::once(0).chain(prefix.len()..output.len()) {
                    let mut terminal = Terminal::new(4, 3, 10).unwrap();
                    assert_eq!(
                        write_until_wrap(&mut terminal, &output[..split]).unwrap(),
                        (split, false)
                    );
                    assert_eq!(
                        write_until_wrap(&mut terminal, &output[split..]).unwrap(),
                        (prefix.len().saturating_sub(split), true)
                    );
                    let mut screen = agent_interface_term::Screen::default();
                    terminal.read_screen(&mut screen).unwrap();
                    assert_eq!(screen.cell(0, 3).unwrap().0, "d");
                }
            }
        }
    }

    #[test]
    fn characters_that_fit_the_last_columns_keep_streaming() {
        for (output, col, glyph) in [("abcd\r───┐", 3, "┐"), ("abcd\rab界", 2, "界")] {
            for split in 0..=output.len() {
                let mut terminal = Terminal::new(4, 3, 10).unwrap();
                for part in [&output.as_bytes()[..split], &output.as_bytes()[split..]] {
                    assert_eq!(
                        write_until_wrap(&mut terminal, part).unwrap(),
                        (part.len(), false)
                    );
                }
                let mut screen = agent_interface_term::Screen::default();
                terminal.read_screen(&mut screen).unwrap();
                assert_eq!(screen.cell(0, col).unwrap().0, glyph);
            }
        }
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
}
