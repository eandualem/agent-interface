//! Commands a control-mode client writes to tmux.

use std::fmt::Write;

use crate::control::PaneId;

/// Returns the command that types `bytes` into `pane`, with its line end,
/// ready to write to a control-mode client's standard input.
///
/// `send-keys -H` delivers each byte as given to that exact pane, without
/// tmux's key tables (`ARCHITECTURE.md`).
pub fn send_bytes(pane: PaneId, bytes: &[u8]) -> String {
    let extra = bytes.len().saturating_mul(3).saturating_add(1);
    let mut command = String::with_capacity(28usize.saturating_add(extra));
    let _ = write!(command, "send-keys -H -t %{}", pane.0);
    append_bytes(command, bytes)
}

/// Types only while the pane belongs to this window and source session.
pub fn send_bytes_in_session(session: u32, window: u32, pane: PaneId, bytes: &[u8]) -> String {
    let extra = bytes.len().saturating_mul(3).saturating_add(1);
    let mut command = String::with_capacity(54usize.saturating_add(extra));
    let _ = write!(
        command,
        "send-keys -H -t '${session}:@{window}.%{}'",
        pane.0
    );
    append_bytes(command, bytes)
}

const HEX_TABLE: [u8; 256 * 3] = {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut table = [0u8; 256 * 3];
    let mut i = 0;
    while i < 256 {
        table[i * 3] = b' ';
        table[i * 3 + 1] = DIGITS[i >> 4];
        table[i * 3 + 2] = DIGITS[i & 0x0f];
        i += 1;
    }
    table
};

const HEX_TOKENS: &str = match std::str::from_utf8(&HEX_TABLE) {
    Ok(text) => text,
    Err(_) => unreachable!(),
};

fn append_bytes(mut command: String, bytes: &[u8]) -> String {
    command.reserve(bytes.len().saturating_mul(3).saturating_add(1));
    for &byte in bytes {
        let offset = usize::from(byte) * 3;
        command.push_str(&HEX_TOKENS[offset..offset + 3]);
    }
    command.push('\n');
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_every_byte_in_hexadecimal_to_the_exact_pane() {
        assert_eq!(
            send_bytes(PaneId(3), b"a\r\x1b\xff"),
            "send-keys -H -t %3 61 0d 1b ff\n"
        );
    }

    #[test]
    fn encodes_all_256_byte_values_and_session_targets_exactly() {
        let all: Vec<u8> = (0u8..=255).collect();
        let mut expected = String::from("send-keys -H -t '$7:@2.%9'");
        for byte in &all {
            let _ = write!(expected, " {byte:02x}");
        }
        expected.push('\n');
        assert_eq!(send_bytes_in_session(7, 2, PaneId(9), &all), expected);
        assert_eq!(send_bytes(PaneId(0), b""), "send-keys -H -t %0\n");
    }
}
