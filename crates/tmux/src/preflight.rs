//! Read-only executable preflight; no server connection or product activation.

use std::{
    cmp::Ordering,
    io,
    path::Path,
    process::{Command, Output},
    time::Duration,
};

use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

const CANNOT_RUN: &str =
    "Cannot run tmux -V; tmux 3.4 or newer is required. Check the tmux executable in PATH.";
const UNKNOWN: &str = "Cannot verify tmux version; tmux 3.4 or newer is required. Install a numbered build and check tmux -V.";

/// Verify the executable selected by the connection layer, including its
/// platform-specific fallback locations, without contacting a server.
pub fn check_executable(binary: &Path) -> io::Result<String> {
    let output =
        ask_version(binary, Duration::from_secs(5)).map_err(|_| io::Error::other(CANNOT_RUN))?;
    let version = report(&output).ok_or_else(|| io::Error::other(UNKNOWN))?;
    match supported(version) {
        Some(true) => Ok(version.to_owned()),
        Some(false) => Err(io::Error::other(format!(
            "{version} detected; tmux 3.4 or newer is required. Upgrade tmux."
        ))),
        None => Err(io::Error::other(UNKNOWN)),
    }
}

/// Run `binary -V`, which must answer within `limit`.
pub(crate) fn ask_version(binary: &Path, limit: Duration) -> io::Result<Output> {
    let mut command = Command::new(binary);
    command.arg("-V").env_remove("TMUX").env_remove("TMUX_PANE");
    super::discovery::capture(command, limit)
}

/// What `-V` said, such as "tmux 3.8a", if it succeeded.
pub(crate) fn report(output: &Output) -> Option<&str> {
    let said = std::str::from_utf8(&output.stdout).ok()?;
    output.status.success().then(|| {
        said.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}'))
    })
}

/// Verify the connected server's `#{version}` reply before enabling pane I/O.
/// A newer executable does not imply that an already-running server is supported.
/// This only validates a report; it runs no command and changes no server state.
pub fn check_server_version(version: &str) -> io::Result<()> {
    match supported(&format!("tmux {version}")) {
        Some(true) => Ok(()),
        Some(false) => Err(io::Error::other(format!(
            "tmux server {version} detected; tmux 3.4 or newer is required. Upgrade the server."
        ))),
        None => Err(io::Error::other(
            "Cannot verify tmux server version; tmux 3.4 or newer is required. Use a numbered server build.",
        )),
    }
}

/// Whether a report names 3.4 or newer; `None` when it names no version.
pub(crate) fn supported(report: &str) -> Option<bool> {
    at_least(report, 3, 4)
}

// Accepted form: tmux (?:next-)?(\d+)\.(\d+)(?:[a-zA-Z][\w.-]*|[-+][\w.-]+)?
fn at_least(report: &str, floor_major: u32, floor_minor: u32) -> Option<bool> {
    let version = report.strip_prefix("tmux ")?;
    let version = version.strip_prefix("next-").unwrap_or(version);
    let (major, rest) = number(version, floor_major)?;
    let (minor, suffix) = number(rest.strip_prefix('.')?, floor_minor)?;
    if let Some(first) = suffix.chars().next() {
        let rest = &suffix[first.len_utf8()..];
        if !(first.is_ascii_alphabetic() || matches!(first, '-' | '+') && !rest.is_empty())
            || !rest.chars().all(|ch| {
                matches!(ch, '_' | '.' | '-')
                    || matches!(
                        ch.general_category_group(),
                        GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number
                    )
            })
        {
            return None;
        }
    }
    Some(major > Ordering::Equal || major == Ordering::Equal && minor != Ordering::Less)
}

// Compare with `floor` without imposing a machine-integer limit on the report.
fn number(text: &str, floor: u32) -> Option<(Ordering, &str)> {
    let mut value = 0;
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        if ch.general_category() != GeneralCategory::DecimalNumber {
            break;
        }
        // Unicode decimal digits occur in ascending groups of ten. Adjacent
        // groups (for example mathematical digits) are handled by modulo ten.
        let mut start = ch as u32;
        while char::from_u32(start - 1)
            .is_some_and(|previous| previous.general_category() == GeneralCategory::DecimalNumber)
        {
            start -= 1;
        }
        let digit = (ch as u32 - start) % 10;
        value = (value * 10 + digit).min(floor + 1);
        end = index + ch.len_utf8();
    }
    (end > 0).then(|| (value.cmp(&floor), &text[end..]))
}
