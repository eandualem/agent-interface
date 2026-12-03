//! Detect a wide character before the engine can blank the last column.

use std::ops::Range;

use super::{Error, Terminal};

/// An unfinished UTF-8 scalar in the pane's output. Its prefix may already
/// be in the engine's decoder when the rest arrives in a later write.
#[derive(Default)]
pub(super) struct Utf8Prefix {
    bytes: [u8; 4],
    len: usize,
}

impl Utf8Prefix {
    /// Finds the bytes in this slice that complete the next wide scalar.
    fn next_wide(&mut self, bytes: &[u8]) -> Option<Range<usize>> {
        if self.len == 0 && bytes.is_ascii() {
            return None;
        }
        let mut at = 0;
        let mut start = 0;
        while at < bytes.len() {
            if self.len == 0 {
                at += bytes[at..]
                    .iter()
                    .position(|byte| (0xc2..=0xf4).contains(byte))?;
                start = at;
                self.bytes[0] = bytes[at];
                self.len = 1;
                at += 1;
            }
            let needed = self.bytes[0].leading_ones() as usize;
            while self.len < needed {
                let &byte = bytes.get(at)?;
                if byte == 0x7f {
                    // The native decoder ignores DEL even inside a scalar.
                    at += 1;
                    continue;
                }
                if byte & 0xc0 != 0x80 {
                    self.len = 0;
                    break;
                }
                self.bytes[self.len] = byte;
                self.len += 1;
                at += 1;
            }
            if self.len == needed {
                self.len = 0;
                if let Ok(text) = str::from_utf8(&self.bytes[..needed])
                    && libghostty_vt::unicode::codepoint_width(text.chars().next().unwrap()) == 2
                {
                    return Some(start..at);
                }
            }
        }
        None
    }
}

impl Terminal {
    /// Feeds pane output up to a wide character that cannot fit on this row.
    /// tmux preserves the cell it wraps over, while the engine writes a spacer
    /// there. The caller requests a tmux capture on a short write.
    pub fn write_before_wide_wrap(&mut self, bytes: &[u8]) -> Result<usize, Error> {
        let mut fed = 0;
        while let Some(wide) = self.wide_wrap.next_wide(&bytes[fed..]) {
            let start = fed + wide.start;
            if start > fed {
                self.write(&bytes[fed..start]);
            }
            if self.engine.cursor_x().map_err(Error)? + 1 == self.engine.cols().map_err(Error)?
                && (!self.cursor_pending_wrap()? || !self.autowrap()?)
            {
                return Ok(start);
            }
            fed += wide.end;
            self.write(&bytes[start..fed]);
        }
        if fed < bytes.len() {
            self.write(&bytes[fed..]);
        }
        Ok(bytes.len())
    }
}
