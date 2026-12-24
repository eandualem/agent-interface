//! What the pane says about a message, a connection ID or a peer. These rules
//! hold no state and draw nothing, so both the live pane and its preview use them.
use agent_interface_roster::profiles::peers as api;
use api::{Direction, Receipt};

/// The colour a state line takes: quiet, done, or a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Muted,
    Ok,
    Attention,
}

/// One short line under a message saying where it stands.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StateLine {
    pub icon: &'static str,
    pub text: String,
    pub tone: Tone,
}

fn line(icon: &'static str, text: impl Into<String>, tone: Tone) -> StateLine {
    StateLine {
        icon,
        text: text.into(),
        tone,
    }
}

/// A service timestamp as local time, with its day when that is not today
/// ("10:12", "yesterday 10:12", "16 Dec 10:12"), or as sent when it does not
/// parse.
pub(in crate::desktop) fn clock(stamp: &str) -> String {
    clock_at(stamp, &chrono::Local::now())
}

/// [`clock`], as it reads at `now`.
fn clock_at<Tz: chrono::TimeZone>(stamp: &str, now: &chrono::DateTime<Tz>) -> String {
    chrono::DateTime::parse_from_rfc3339(stamp).map_or_else(
        |_| stamp.to_owned(),
        |at| {
            let at = at.with_timezone(&now.timezone()).fixed_offset();
            crate::desktop::site_requests::moment(&at, &now.fixed_offset())
        },
    )
}

/// When a request expires, from its service timestamp: the local date,
/// such as "17 December", and how far off it is from `today`: "today",
/// "tomorrow" or "in 6 days". `None` when the stamp does not parse.
pub(super) fn expiry(stamp: &str, today: chrono::NaiveDate) -> Option<(String, String)> {
    let at = chrono::DateTime::parse_from_rfc3339(stamp)
        .ok()?
        .with_timezone(&chrono::Local)
        .date_naive();
    let days = (at - today).num_days();
    let when = match days {
        ..=0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        n => format!("in {n} days"),
    };
    Some((at.format("%-d %B").to_string(), when))
}

/// When something happened, from its service timestamp, beside `today`:
/// "today 01:26", a weekday within the past week such as "Tuesday", else
/// the date, such as "3 December", with the year when it is not this one.
/// `None` when the stamp does not parse.
pub(super) fn when(stamp: &str, today: chrono::NaiveDate) -> Option<String> {
    let (clock, day) = moment(stamp, today)?;
    Some(clock.map_or(day, |clock| format!("today {clock}")))
}

/// As [`when`], but today's time stands alone: "10:15", "Tuesday".
pub(super) fn when_short(stamp: &str, today: chrono::NaiveDate) -> Option<String> {
    let (clock, day) = moment(stamp, today)?;
    Some(clock.unwrap_or(day))
}

/// A stamp's local time when it is `today`, else its day.
fn moment(stamp: &str, today: chrono::NaiveDate) -> Option<(Option<String>, String)> {
    use chrono::Datelike;
    let at = chrono::DateTime::parse_from_rfc3339(stamp)
        .ok()?
        .with_timezone(&chrono::Local);
    let date = at.date_naive();
    Some(match (today - date).num_days() {
        0 => (Some(at.format("%H:%M").to_string()), String::new()),
        1..=6 => (None, date.format("%A").to_string()),
        _ if date.year() == today.year() => (None, date.format("%-d %B").to_string()),
        _ => (None, date.format("%-d %B %Y").to_string()),
    })
}

/// A sent request that has not reached the other profile yet.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Underway {
    /// Before a first try ends, rather than after one failed.
    pub sending: bool,
    /// What happens next; empty while sending.
    pub line: String,
    /// A try was refused, rather than not getting through.
    pub refused: bool,
}

impl Underway {
    /// The state in a few words, for a row or a step's title.
    pub fn words(&self) -> &'static str {
        if self.sending {
            "Sending request"
        } else {
            "Not delivered yet"
        }
    }
}

/// Where a pending request this profile sent stands on its way, unless it
/// arrived or the service does not say. A next try already due is under way,
/// not a failure.
pub(super) fn underway(
    r: &api::Invitation,
    now: chrono::DateTime<chrono::Utc>,
    today: chrono::NaiveDate,
) -> Option<Underway> {
    use api::DeliveryState::{Retrying, Sending};
    let delivery = r.delivery.as_ref()?;
    match delivery.state {
        Sending => Some(Underway {
            sending: true,
            line: String::new(),
            refused: false,
        }),
        Retrying => {
            let refused = refusal(r).is_some();
            let why = if refused {
                "The delivery was refused."
            } else {
                "It couldn\u{2019}t get through yet."
            };
            let next = delivery
                .retry_at
                .as_deref()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .filter(|at| *at > now)
                .and_then(|at| moment(&at.to_rfc3339(), today));
            let next = match next {
                Some((Some(clock), _)) => format!("Agent Interface Core tries again at {clock}."),
                Some((None, day)) => format!("Agent Interface Core tries again on {day}."),
                None => "Agent Interface Core is trying again now.".to_owned(),
            };
            Some(Underway {
                sending: false,
                line: format!("{why} {next}"),
                refused,
            })
        }
        _ => None,
    }
}

/// The code with which the delivery of a request this profile sent was refused,
/// while it is tried again.
fn refusal(r: &api::Invitation) -> Option<&str> {
    let delivery = r.delivery.as_ref()?;
    let code = delivery.code.as_deref()?;
    (delivery.state == api::DeliveryState::Retrying && code != "unreachable").then_some(code)
}

/// The codes in `overview` that its pages put in words, each with what it is
/// about: a request's refused delivery, or a refused disconnect.
fn refusals(overview: &api::Overview) -> Vec<(&str, &str)> {
    let requests = overview.invitations.iter();
    let requests = requests.filter_map(|r| Some((r.request_id.as_str(), refusal(r)?)));
    let ended = overview.connections.iter().filter_map(|peer| {
        let failure = peer.revocation_failure.as_ref()?;
        Some((peer.connection.generation.as_str(), failure.code.as_str()))
    });
    requests.chain(ended).collect()
}

/// Leave the codes that `now` has and `last` had not in the log.
pub(super) fn log_refusals(last: Option<&api::Overview>, now: &api::Overview) {
    let known = last.map(refusals).unwrap_or_default();
    for refused in refusals(now) {
        if !known.contains(&refused) {
            tracing::warn!(event = "connection_refused", code = refused.1);
        }
    }
}

/// Which revision `m` is, when it is a later draft: a first draft has no pill.
pub(super) fn revision(m: &api::Message) -> Option<u32> {
    m.revision.filter(|&n| n > 1)
}

/// The state line for `m`, whose local agent is `local`. A message waiting
/// for review has none: its card says so instead.
pub(super) fn state_line(m: &api::Message, local: &str) -> Option<StateLine> {
    use Tone::{Attention, Muted, Ok};
    let incoming = m.direction == Direction::Incoming;
    if m.state == "pending_review" {
        return None;
    }
    // When the person decided, before the line's own ending.
    let decided = m
        .decided_at
        .as_deref()
        .map(|at| format!(" {}", clock(at)))
        .unwrap_or_default();
    if let Receipt::Confirmed {
        outcome,
        recorded_at,
    } = &m.receipt
    {
        let at = clock(recorded_at);
        match outcome.as_str() {
            "delivered" => return Some(line("check-check", format!("Delivered {at}"), Ok)),
            // A full inbox can decline automatically. Only a local decision
            // timestamp on an incoming message identifies a personal choice.
            "declined" if !incoming => {
                return Some(line("x", format!("Declined by recipient {at}"), Attention));
            }
            "declined" if m.decided_at.is_none() => {
                return Some(line("x", format!("Declined {at}"), Muted));
            }
            "declined" => return Some(line("x", format!("You declined it{decided}"), Muted)),
            _ => {}
        }
    }
    Some(match m.state.as_str() {
        "queued" => line("clock", "Queued", Muted),
        "uploaded" | "received" => line("check", "Sent · waiting for their receipt", Muted),
        "delivered" => line("check-check", "Delivered", Ok),
        "passed" if incoming => line(
            "check",
            format!("You passed it through{decided} · {local} has it"),
            Ok,
        ),
        "passed" => line(
            "check",
            format!("You passed it through{decided} · sending"),
            Muted,
        ),
        "declined" if m.decided_at.is_none() => line("x", "Declined", Muted),
        "declined" => line("x", format!("You declined it{decided}"), Muted),
        "revision_requested" => line(
            "corner-down-left",
            format!("Sent back to {local} to revise"),
            Muted,
        ),
        "upload_failed" => {
            let reason = m
                .upload_failure
                .as_ref()
                .map_or_else(|| "it was refused".to_owned(), |f| f.code.replace('_', " "));
            let retry = m
                .upload_failure
                .as_ref()
                .and_then(|f| f.retry_at.as_deref())
                .map(|at| format!(" · Agent Interface Core retries {}", clock(at)))
                .unwrap_or_default();
            line(
                "triangle-alert",
                format!("Not sent: {reason}{retry}"),
                Attention,
            )
        }
        "expired" => line(
            "triangle-alert",
            "Expired before it was delivered",
            Attention,
        ),
        "revoked" => line(
            "triangle-alert",
            "Not delivered: the connection was disconnected",
            Attention,
        ),
        "upload_unconfirmed" => line("clock", "Upload unconfirmed", Muted),
        "outcome_unknown" => line("clock", "Delivery outcome unknown", Muted),
        "delivery_uncertain" => line("clock", "Delivery uncertain", Muted),
        _ if matches!(m.receipt, Receipt::Uncertain) => line("clock", "Delivery uncertain", Muted),
        other => line("clock", sentence(&other.replace('_', " ")), Muted),
    })
}

/// The state line for `share`, from `peer` or to it. A share waiting for
/// review has none: its card says so instead. A state this app does not
/// know is shown alone, without a reason.
pub(super) fn share_line(share: &api::Share, peer: &str) -> Option<StateLine> {
    use Tone::{Attention, Muted, Ok};
    use api::{ShareReason as Why, ShareState as State};
    let incoming = share.direction == Direction::Incoming;
    let ended = share
        .ended_at
        .as_deref()
        .map(|at| format!(" {}", clock(at)))
        .unwrap_or_default();
    let why = match share.reason {
        Some(Why::DigestMismatch) => ": its parts did not make what was offered",
        Some(Why::BadChunk) => ": a part was out of form",
        Some(Why::BadContent) => ": it was not a Document or Sheet that could be read",
        Some(Why::ReviewFull) => ": too many shares were waiting for review",
        Some(Why::ReceivingFull) => ": too many shares were arriving at once",
        Some(Why::StorageFull) => ": there was no room for it",
        Some(Why::Incomplete) => ": not every part arrived in time",
        Some(Why::NotUploaded) => ": not every part could be sent in time",
        Some(Why::Unknown) | None => "",
    };
    Some(match share.state {
        State::PendingReview => return None,
        State::Queued => line("clock", "Waiting to leave", Muted),
        State::Sending => line("send", "Sending", Muted),
        State::Arrived => line(
            "check",
            format!("Arrived · {peer} has not kept or declined it yet"),
            Muted,
        ),
        State::Receiving => line("download", "Arriving", Muted),
        State::Kept if incoming => line(
            "check-check",
            match share.kept_as {
                Some(api::KeptAs::Document { .. }) => {
                    format!("You kept it{ended} · it is one of your Documents")
                }
                Some(api::KeptAs::Sheet { .. }) => {
                    format!("You kept it{ended} · it is one of your Sheets")
                }
                Some(api::KeptAs::Unknown) | None => format!("You kept it{ended}"),
            },
            Ok,
        ),
        State::Kept => line("check-check", format!("{peer} kept it{ended}"), Ok),
        State::Declined if incoming => line("x", format!("You declined it{ended}"), Muted),
        State::Declined => line("x", format!("{peer} declined it{ended}"), Attention),
        State::Refused if incoming => line("triangle-alert", format!("Not kept{why}"), Attention),
        State::Refused => line("triangle-alert", format!("Refused{why}"), Attention),
        State::Failed => line("triangle-alert", format!("Failed{why}"), Attention),
        State::Expired => line(
            "triangle-alert",
            "Lapsed before it was kept or declined",
            Attention,
        ),
        State::NotDelivered => line("triangle-alert", format!("Not delivered{why}"), Attention),
        State::OutcomeUnknown => line(
            "clock",
            format!("No final word came · {peer} may have it"),
            Attention,
        ),
        State::Revoked => line(
            "link-2-off",
            "The connection stopped before it ended",
            Attention,
        ),
        State::Unknown => line("clock", "State not known", Muted),
    })
}

/// A byte size for people, as `840 bytes`, `12 KB`, `1.4 MB` or `20.0 GB`.
pub(in crate::desktop::views) fn size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    match bytes {
        0..KB => format!("{bytes} bytes"),
        KB..MB => format!("{} KB", bytes.div_ceil(KB)),
        MB..GB => format!("{:.1} MB", bytes as f64 / MB as f64),
        _ => format!("{:.1} GB", bytes as f64 / GB as f64),
    }
}

/// A connection's name, or "Unnamed profile" with its short fingerprint.
pub(in crate::desktop::views) fn known_as(name: Option<&str>, peer_id: &str) -> String {
    match display_name(name) {
        "Unnamed profile" => format!("Unnamed profile {}", fingerprint(peer_id)),
        name => name.to_owned(),
    }
}

pub(super) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// How many lines a message body shows before it is cut.
pub(super) const CUT_LINES: usize = 4;
/// About how many characters fill one line of a message card, so one long
/// paragraph is cut near four drawn lines too.
pub(super) const CUT_LINE_CHARS: usize = 90;

/// A body longer than [`CUT_LINES`] lines, or than that many lines' worth
/// of characters: the start shown, and how many source lines are left (at
/// least one). `None` when the whole body fits. A code fence opened in the
/// start is closed there, so the start still reads as Markdown.
pub(super) fn cut(text: &str) -> Option<(String, usize)> {
    let text = text.trim_end();
    let lines = text
        .match_indices('\n')
        .nth(CUT_LINES - 1)
        .map_or(text.len(), |(at, _)| at);
    let chars = text
        .char_indices()
        .nth(CUT_LINES * CUT_LINE_CHARS)
        .map_or(text.len(), |(at, _)| at);
    let mut end = lines.min(chars);
    if end == text.len() {
        return None;
    }
    let mid_line = end == chars && !text[end..].starts_with('\n');
    if mid_line {
        // End on a word of the same line where one is near, never inside
        // a character.
        let line = text[..end].rfind('\n').map_or(0, |at| at + 1);
        if let Some(space) = text[line..end].rfind([' ', '\t'])
            && line + space > end.saturating_sub(CUT_LINE_CHARS)
        {
            end = line + space;
        }
    }
    let rest = &text[end..];
    let more = rest
        .strip_prefix('\n')
        .unwrap_or(rest)
        .lines()
        .count()
        .max(1);
    let mut shown = text[..end].trim_end().to_owned();
    if mid_line {
        shown.push('…');
    }
    if let Some(fence) = open_fence(&shown) {
        shown.push('\n');
        shown.push_str(&fence);
    }
    Some((shown, more))
}

/// The code fence `text` leaves open, as the line that closes it: a run of
/// at least three backticks or tildes opens one, and only a bare run of the
/// same mark, at least as long, closes it.
fn open_fence(text: &str) -> Option<String> {
    let mut open: Option<(char, usize)> = None;
    for line in text.lines() {
        let line = line.trim_start();
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let run = line.chars().take_while(|&c| c == mark).count();
        // A backtick line with more backticks after its run is inline code.
        if run < 3 || (mark == '`' && line[run..].contains('`')) {
            continue;
        }
        match open {
            None => open = Some((mark, run)),
            Some((opened, length))
                if opened == mark && run >= length && line[run..].trim().is_empty() =>
            {
                open = None
            }
            Some(_) => {}
        }
    }
    open.map(|(mark, length)| mark.to_string().repeat(length))
}

/// The link that opens a cut body, or closes an opened one.
pub(super) fn cut_label(more: usize, open: bool) -> String {
    match (open, more) {
        (true, _) => "Show less".into(),
        (false, 1) => "Show more · 1 more line".into(),
        (false, n) => format!("Show more · {n} more lines"),
    }
}

/// What a pasted connection ID turned out to be.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum IdCheck {
    /// Nothing typed yet.
    Empty,
    /// The ID as Agent Interface Core will take it, and its last eight hex
    /// characters to confirm it by.
    Valid { id: String, ending: String },
    /// This profile's own ID, or a malformed one: the reason.
    Invalid(&'static str),
}

/// Check a pasted ID as Agent Interface Core does: `v1:` and 64 lowercase hex
/// characters. A paste may carry spaces or a line break, which are dropped.
pub(super) fn check_id(input: &str, local: &str) -> IdCheck {
    let id: String = input.split_whitespace().collect();
    if id.is_empty() {
        return IdCheck::Empty;
    }
    let Some(hex) = id.strip_prefix("v1:") else {
        return IdCheck::Invalid("A connection ID starts with v1:");
    };
    if !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return IdCheck::Invalid("After v1:, a connection ID has only 0–9 and a–f");
    }
    if hex.len() != 64 {
        return IdCheck::Invalid("After v1:, a connection ID has 64 characters");
    }
    if id == local {
        return IdCheck::Invalid("This is this profile’s own ID");
    }
    let ending = format!("…{}", &hex[hex.len() - 8..]);
    IdCheck::Valid { id, ending }
}

/// A review decision the person can take on a waiting message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Pass,
    Revise,
    Decline,
}

/// The decisions a waiting message offers: only the local agent's own
/// outgoing message can be sent back to revise.
pub(super) fn review_actions(direction: Direction) -> &'static [Action] {
    match direction {
        Direction::Outgoing => &[Action::Pass, Action::Revise, Action::Decline],
        Direction::Incoming => &[Action::Pass, Action::Decline],
    }
}

/// The line beside the actions saying what Pass through does.
pub(super) fn pass_note(direction: Direction, local: &str, peer: &str) -> String {
    match direction {
        Direction::Outgoing => format!("Pass through sends it to {peer} unchanged."),
        Direction::Incoming => format!("Pass through delivers it to {local} and notifies it."),
    }
}

/// The name a connection is shown by: the profile's own, else "Unnamed
/// profile", which is always shown with its [`fingerprint`].
pub(in crate::desktop) fn display_name(name: Option<&str>) -> &str {
    name.map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Unnamed profile")
}

/// A connection ID shortened to its first 8 and last 4 hex characters.
pub(in crate::desktop) fn fingerprint(id: &str) -> String {
    short_id(id, 8)
}

pub(in crate::desktop) fn short_id(id: &str, prefix: usize) -> String {
    let hex = id.strip_prefix("v1:").unwrap_or(id);
    match (hex.get(..prefix), hex.get(hex.len().saturating_sub(4)..)) {
        (Some(start), Some(end)) if hex.len() > prefix + 4 => format!("{start}…{end}"),
        _ => hex.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_id_is_checked_as_agent_interface_core_checks_it() {
        let local = format!("v1:{}", "1a".repeat(32));
        let other = format!("v1:{}5c0ffee1", "0".repeat(56));
        assert_eq!(check_id("  ", &local), IdCheck::Empty);
        assert_eq!(
            check_id(&format!(" {}\n{} ", &other[..20], &other[20..]), &local),
            IdCheck::Valid {
                id: other.clone(),
                ending: "…5c0ffee1".into()
            }
        );
        let uppercase = other.to_uppercase().replace("V1:", "v1:");
        let mut reasons = std::collections::BTreeSet::new();
        for (invalid, expected_terms) in [
            (local.as_str(), &["own"][..]),
            (&other[3..], &["v1:", "starts"][..]),
            (&other[..40], &["64"][..]),
            (uppercase.as_str(), &["0–9", "a–f"][..]),
        ] {
            let IdCheck::Invalid(reason) = check_id(invalid, &local) else {
                panic!("expected invalid id for {invalid:?}");
            };
            assert!(!reason.trim().is_empty());
            let lower = reason.to_lowercase();
            for term in expected_terms {
                assert!(
                    lower.contains(term),
                    "expected {term:?} in invalid reason {reason:?} for {invalid:?}"
                );
            }
            assert!(
                reasons.insert(reason),
                "expected distinct invalid reasons, duplicate: {reason}"
            );
        }
    }

    #[test]
    fn cut_truncates_long_bodies_on_word_boundaries_and_closes_open_fences() {
        // Short body fits without cutting.
        assert_eq!(cut("one\ntwo\nthree\nfour"), None);

        // Exceeding CUT_LINES cuts after four lines and counts remaining lines.
        let six_lines = "l1\nl2\nl3\nl4\nl5\nl6";
        let (shown, more) = cut(six_lines).expect("cut after 4 lines");
        assert_eq!(shown, "l1\nl2\nl3\nl4");
        assert_eq!(more, 2);

        // One long paragraph with a word crossing CUT_LINES * CUT_LINE_CHARS (360) cuts at
        // the preceding space and appends an ellipsis without splitting the word.
        let prefix = "word ".repeat(71);
        let paragraph = format!("{prefix}boundaryword extra");
        let (shown, more) = cut(&paragraph).expect("cut long paragraph");
        assert_eq!(shown, format!("{}…", prefix.trim_end()));
        assert_eq!(more, 1);

        // Unclosed backtick or tilde fences in the kept prefix are closed cleanly,
        // while inline triple backticks and already-closed fences are not.
        let unclosed_bt =
            "```rust\nlet a = 1;\nlet b = 2;\nlet c = 3;\nlet d = 4;\nlet e = 5;\nlet f = 6;\n```";
        let (shown, _) = cut(unclosed_bt).expect("cut inside backtick fence");
        assert!(shown.ends_with("\n```"));

        let unclosed_tilde = "~~~~\na\nb\nc\nd\ne\nf\n~~~~";
        let (shown, _) = cut(unclosed_tilde).expect("cut inside tilde fence");
        assert!(shown.ends_with("\n~~~~"));

        let closed_and_inline = "```code``` inline\n```\nline\n```\nline5\nline6";
        let (shown, _) = cut(closed_and_inline).expect("cut after closed fence");
        assert_eq!(shown, "```code``` inline\n```\nline\n```");
    }

    #[test]
    fn expiry_gives_the_local_date_and_how_far_off_it_is() {
        use chrono::TimeZone;
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        // Noon local time, so no time zone moves the date.
        let at = |day| {
            let noon = chrono::NaiveDate::from_ymd_opt(2026, 12, day)
                .unwrap()
                .and_hms_opt(12, 0, 0)
                .unwrap();
            chrono::Local
                .from_local_datetime(&noon)
                .unwrap()
                .to_rfc3339()
        };
        let said = |day| expiry(&at(day), today).map(|(date, when)| format!("{date}, {when}"));
        assert_eq!(said(17).as_deref(), Some("17 December, in 6 days"));
        assert_eq!(said(12).as_deref(), Some("12 December, tomorrow"));
        assert_eq!(said(11).as_deref(), Some("11 December, today"));
        assert_eq!(expiry("not a time", today), None);
    }

    #[test]
    fn underway_says_a_refusal_apart_from_not_getting_through_and_never_the_relay() {
        let now: chrono::DateTime<chrono::Utc> = "2026-11-21T12:00:00Z".parse().unwrap();
        let today = now.with_timezone(&chrono::Local).date_naive();
        let sent = |delivery: serde_json::Value| -> api::Invitation {
            serde_json::from_value(serde_json::json!({
                "request_id": "r1",
                "peer_id": format!("v1:{}", "1a".repeat(32)),
                "display_name": null,
                "direction": "outgoing",
                "expires_at": "2026-11-28T12:00:00Z",
                "state": "pending",
                "generation": null,
                "delivery": delivery,
            }))
            .unwrap()
        };
        let retrying = |code, at| {
            underway(
                &sent(serde_json::json!({"state": "retrying", "code": code, "retry_at": at})),
                now,
                today,
            )
            .unwrap()
        };
        let next = when_short("2026-11-21T12:00:30Z", today).unwrap();

        let refused = retrying("unauthorized", "2026-11-21T12:00:30Z");
        assert!(refused.refused && !refused.sending);
        assert_eq!(refused.words(), "Not delivered yet");
        assert_eq!(
            refused.line,
            format!("The delivery was refused. Agent Interface Core tries again at {next}.")
        );
        let lost = retrying("unreachable", "2026-11-21T11:59:00Z");
        assert!(!lost.refused);
        assert_eq!(
            lost.line,
            "It couldn\u{2019}t get through yet. Agent Interface Core is trying again now."
        );
        let sending = underway(&sent(serde_json::json!({"state": "sending"})), now, today);
        assert_eq!(sending.map(|u| u.words()), Some("Sending request"));
        assert_eq!(
            underway(&sent(serde_json::json!({"state": "sent"})), now, today),
            None
        );
        assert_eq!(underway(&sent(serde_json::Value::Null), now, today), None);
    }

    #[test]
    fn a_time_of_another_day_says_which() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-24T00:20:00+01:00").unwrap();
        let read = |stamp| clock_at(stamp, &now);
        assert_eq!(read("2026-12-23T23:05:00Z"), "00:05");
        assert_eq!(read("2026-12-23T22:55:00Z"), "yesterday 23:55");
        assert_eq!(read("2026-12-16T09:12:00Z"), "16 Dec 10:12");
        // A retry or a join code can fall into tomorrow.
        assert_eq!(read("2026-12-24T23:05:00Z"), "25 Dec 00:05");
        assert_eq!(read("not a time"), "not a time");
    }

    #[test]
    fn when_says_todays_time_a_weekday_this_week_then_the_date() {
        use chrono::TimeZone;
        // Friday 11 December 2026.
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let at = |y, m, d| {
            let local = chrono::NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(1, 26, 0)
                .unwrap();
            chrono::Local
                .from_local_datetime(&local)
                .unwrap()
                .to_rfc3339()
        };
        assert_eq!(
            when(&at(2026, 12, 11), today).as_deref(),
            Some("today 01:26")
        );
        assert_eq!(
            when_short(&at(2026, 12, 11), today).as_deref(),
            Some("01:26")
        );
        assert_eq!(when(&at(2026, 12, 8), today).as_deref(), Some("Tuesday"));
        assert_eq!(when(&at(2026, 12, 5), today).as_deref(), Some("Saturday"));
        assert_eq!(when(&at(2026, 12, 4), today).as_deref(), Some("4 December"));
        assert_eq!(
            when(&at(2025, 12, 3), today).as_deref(),
            Some("3 December 2025")
        );
        // A later day, such as a retry due tomorrow, is never "today".
        assert_eq!(
            when(&at(2026, 12, 12), today).as_deref(),
            Some("12 December")
        );
        assert_eq!(when("not a time", today), None);
    }

    #[test]
    fn share_and_state_lines_reflect_receipts_failures_and_outcomes() {
        // Fingerprint (first 8 + last 4 hex), known_as, and human-readable byte sizes.
        let pid = format!("v1:12345678{}cdef", "0".repeat(52));
        assert_eq!(fingerprint(&pid), "12345678…cdef");
        assert_eq!(known_as(Some("  Alice  "), &pid), "Alice");
        assert_eq!(known_as(Some("   "), &pid), "Unnamed profile 12345678…cdef");
        assert_eq!(size(840), "840 bytes");
        assert_eq!(size(12 * 1024), "12 KB");
        assert_eq!(size(1_572_864), "1.5 MB");

        // share_line covers pending_review suppression, incoming/outgoing kept, and refused with reason.
        let make_share = |direction: Direction,
                          state: api::ShareState,
                          reason: Option<api::ShareReason>,
                          kept_as: Option<api::KeptAs>| {
            let mut share: api::Share = serde_json::from_value(serde_json::json!({
                "share_id": "sh-1",
                "connection": {"peer_id": pid, "generation": "g1"},
                "direction": match direction { Direction::Incoming => "incoming", Direction::Outgoing => "outgoing" },
                "kind": "document",
                "title": "Plan",
                "size_bytes": 100,
                "content_sha256": "0".repeat(64),
                "state": "pending_review",
                "submitted_at": "2026-01-01T00:00:00Z",
                "expires_at": "2026-01-08T00:00:00Z",
            }))
            .unwrap();
            share.state = state;
            share.reason = reason;
            share.kept_as = kept_as;
            share
        };
        assert!(
            share_line(
                &make_share(
                    Direction::Incoming,
                    api::ShareState::PendingReview,
                    None,
                    None
                ),
                "Partner",
            )
            .is_none()
        );
        let kept_in = share_line(
            &make_share(
                Direction::Incoming,
                api::ShareState::Kept,
                None,
                Some(api::KeptAs::Document {
                    document_id: "d1".into(),
                }),
            ),
            "Partner",
        )
        .unwrap();
        assert!(kept_in.text.contains("You kept it"));
        assert!(kept_in.text.contains("Documents"));

        let kept_out = share_line(
            &make_share(Direction::Outgoing, api::ShareState::Kept, None, None),
            "Partner",
        )
        .unwrap();
        assert!(kept_out.text.contains("Partner kept it"));

        let refused = share_line(
            &make_share(
                Direction::Outgoing,
                api::ShareState::Refused,
                Some(api::ShareReason::StorageFull),
                None,
            ),
            "Partner",
        )
        .unwrap();
        assert!(refused.text.contains("Refused"));
        assert!(refused.text.contains("no room"));

        // state_line suppresses pending_review, formats upload_failed with retry, and prioritizes confirmed receipts.
        let mut msg = api::Message {
            connection: api::Generation {
                peer_id: pid.clone(),
                generation: "g1".into(),
            },
            message_id: "m1".into(),
            direction: Direction::Outgoing,
            text: "hi".into(),
            submitted_at: "2026-01-01T00:00:00Z".into(),
            expires_at: "2026-01-08T00:00:00Z".into(),
            state: "pending_review".into(),
            receipt: Receipt::Missing,
            upload_failure: None,
            revision: Some(2),
            local_agent: Some("main".into()),
            decided_at: None,
        };
        assert!(state_line(&msg, "main").is_none());

        msg.state = "upload_failed".into();
        msg.upload_failure = Some(api::UploadFailure {
            code: "mailbox_full".into(),
            retry_at: Some("2026-01-01T00:05:00Z".into()),
        });
        let failed = state_line(&msg, "main").unwrap();
        assert!(failed.text.contains("Not sent: mailbox full"));
        assert!(failed.text.contains("Agent Interface Core retries"));

        msg.state = "delivered".into();
        msg.receipt = Receipt::Confirmed {
            outcome: "declined".into(),
            recorded_at: "2026-01-01T00:02:00Z".into(),
        };
        let receipt_line = state_line(&msg, "main").unwrap();
        assert!(receipt_line.text.starts_with("Declined by recipient "));
        msg.direction = Direction::Incoming;
        msg.state = "declined".into();
        assert!(
            state_line(&msg, "main")
                .unwrap()
                .text
                .starts_with("Declined ")
        );
        msg.decided_at = Some("2026-01-01T00:01:00Z".into());
        assert!(
            state_line(&msg, "main")
                .unwrap()
                .text
                .starts_with("You declined it ")
        );
    }
}
