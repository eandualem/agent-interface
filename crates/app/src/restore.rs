//! Converts tmux snapshots into engine-independent terminal restore data.
//! Shared with the fidelity harness so it exercises the app's conversion.

use agent_interface_term::restore::{self, Alternate, Restore};
use agent_interface_term::{Attributes, Color, Style, Underline};
use agent_interface_tmux::capture;
use agent_interface_tmux::recovery::{self, Snapshot};

/// Converts an owned snapshot into the terminal state it describes, moving
/// row strings, links, tab stops and pending bytes without cloning.
pub(crate) fn into_restore(snapshot: Snapshot) -> Restore {
    let state = snapshot.state;
    Restore {
        width: state.width,
        height: state.height,
        rows: snapshot.rows.into_iter().map(into_row).collect(),
        history: state.history,
        alternate: state.alternate_saved_cursor.map(|saved_cursor| Alternate {
            saved_rows: snapshot.saved.into_iter().map(into_row).collect(),
            saved_cursor,
        }),
        cursor: state.cursor,
        cursor_visible: state.cursor_visible,
        scroll_region: state.scroll_region,
        tab_stops: state.tab_stops,
        modes: modes(&state.modes),
        pending: snapshot.pending,
    }
}

#[cfg(test)]
static OMIT_BRACKETED_PASTE_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
#[allow(dead_code)] // Included via #[path] from crates/bench where this test hook is unused.
pub(crate) fn set_omit_bracketed_paste_for_test(omit: bool) {
    OMIT_BRACKETED_PASTE_FOR_TEST.store(omit, std::sync::atomic::Ordering::Release);
}

fn modes(modes: &recovery::Modes) -> restore::Modes {
    #[cfg(test)]
    let bracketed_paste =
        if OMIT_BRACKETED_PASTE_FOR_TEST.load(std::sync::atomic::Ordering::Acquire) {
            None
        } else {
            modes.bracketed_paste
        };
    #[cfg(not(test))]
    let bracketed_paste = modes.bracketed_paste;
    restore::Modes {
        cursor_keys: modes.cursor_keys,
        keypad: modes.keypad,
        insert: modes.insert,
        wrap: modes.wrap,
        origin: modes.origin,
        mouse_standard: modes.mouse_standard,
        mouse_button: modes.mouse_button,
        mouse_all: modes.mouse_all,
        mouse_utf8: modes.mouse_utf8,
        mouse_sgr: modes.mouse_sgr,
        bracketed_paste,
        extended_keys: modes.extended_keys.map(|keys| match keys {
            recovery::ExtendedKeys::Off => restore::ExtendedKeys::Off,
            recovery::ExtendedKeys::Level1 => restore::ExtendedKeys::Level1,
            recovery::ExtendedKeys::Level2 => restore::ExtendedKeys::Level2,
        }),
        focus_events: modes.focus_events,
    }
}

fn into_row(row: capture::Row) -> restore::Row {
    restore::Row {
        segments: row
            .segments
            .into_iter()
            .map(|segment| restore::Segment {
                style: style(&segment.style),
                underline_color: color(segment.style.underline_color),
                link: segment.link.map(|link| restore::Link {
                    params: link.params,
                    uri: link.uri,
                }),
                line_drawing: segment.line_drawing,
                text: segment.text,
            })
            .collect(),
    }
}

fn style(style: &capture::Style) -> Style {
    let mut attributes = Attributes::default();
    for (from, to) in [
        (capture::Attributes::BOLD, Attributes::BOLD),
        (capture::Attributes::FAINT, Attributes::FAINT),
        (capture::Attributes::ITALIC, Attributes::ITALIC),
        (capture::Attributes::BLINK, Attributes::BLINK),
        (capture::Attributes::INVERSE, Attributes::INVERSE),
        (capture::Attributes::INVISIBLE, Attributes::INVISIBLE),
        (
            capture::Attributes::STRIKETHROUGH,
            Attributes::STRIKETHROUGH,
        ),
        (capture::Attributes::OVERLINE, Attributes::OVERLINE),
    ] {
        if style.attributes.contains(from) {
            attributes.insert(to);
        }
    }
    Style {
        foreground: color(style.foreground),
        background: color(style.background),
        underline: match style.underline {
            capture::Underline::None => Underline::None,
            capture::Underline::Single => Underline::Single,
            capture::Underline::Double => Underline::Double,
            capture::Underline::Curly => Underline::Curly,
            capture::Underline::Dotted => Underline::Dotted,
            capture::Underline::Dashed => Underline::Dashed,
        },
        attributes,
    }
}

fn color(color: capture::Color) -> Color {
    match color {
        capture::Color::Default => Color::Default,
        capture::Color::Palette(index) => Color::Palette(index),
        capture::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_tmux::control::PaneId;

    #[test]
    fn into_restore_preserves_screens_styles_links_modes_tabs_and_pending() {
        let mut attrs = capture::Attributes::default();
        attrs.insert(capture::Attributes::BOLD);
        attrs.insert(capture::Attributes::OVERLINE);
        let segment = capture::Segment {
            style: capture::Style {
                foreground: capture::Color::Rgb(10, 20, 30),
                background: capture::Color::Palette(7),
                underline_color: capture::Color::Rgb(200, 100, 50),
                underline: capture::Underline::Curly,
                attributes: attrs,
            },
            link: Some(capture::Link {
                params: "id=link1".into(),
                uri: "https://example.com".into(),
            }),
            line_drawing: true,
            text: "hello".into(),
        };
        let saved_segment = capture::Segment {
            text: "saved-primary".into(),
            ..segment.clone()
        };
        let snapshot = Snapshot {
            pane: PaneId(4),
            rows: vec![capture::Row {
                segments: vec![segment],
            }],
            saved: vec![capture::Row {
                segments: vec![saved_segment],
            }],
            state: recovery::PaneState {
                left: 1,
                top: 2,
                width: 80,
                height: 24,
                history: 3,
                alternate_saved_cursor: Some((4, 5)),
                cursor: (6, 7),
                cursor_visible: false,
                scroll_region: (1, 22),
                tab_stops: vec![8, 16, 24],
                modes: recovery::Modes {
                    cursor_keys: true,
                    wrap: true,
                    bracketed_paste: Some(true),
                    extended_keys: Some(recovery::ExtendedKeys::Level2),
                    extended_keys_csi_u: Some(true),
                    focus_events: Some(false),
                    ..recovery::Modes::default()
                },
            },
            pending: b"\x1b[38;2;".to_vec(),
        };
        let actual = into_restore(snapshot);

        let mut expected_attrs = Attributes::default();
        expected_attrs.insert(Attributes::BOLD);
        expected_attrs.insert(Attributes::OVERLINE);
        let expected_segment = restore::Segment {
            style: Style {
                foreground: Color::Rgb(10, 20, 30),
                background: Color::Palette(7),
                underline: Underline::Curly,
                attributes: expected_attrs,
            },
            underline_color: Color::Rgb(200, 100, 50),
            link: Some(restore::Link {
                params: "id=link1".into(),
                uri: "https://example.com".into(),
            }),
            line_drawing: true,
            text: "hello".into(),
        };
        let expected_saved_segment = restore::Segment {
            text: "saved-primary".into(),
            ..expected_segment.clone()
        };
        assert_eq!(
            actual,
            Restore {
                width: 80,
                height: 24,
                rows: vec![restore::Row {
                    segments: vec![expected_segment],
                }],
                history: 3,
                alternate: Some(Alternate {
                    saved_rows: vec![restore::Row {
                        segments: vec![expected_saved_segment],
                    }],
                    saved_cursor: (4, 5),
                }),
                cursor: (6, 7),
                cursor_visible: false,
                scroll_region: (1, 22),
                tab_stops: vec![8, 16, 24],
                modes: restore::Modes {
                    cursor_keys: true,
                    keypad: false,
                    insert: false,
                    wrap: true,
                    origin: false,
                    mouse_standard: false,
                    mouse_button: false,
                    mouse_all: false,
                    mouse_utf8: false,
                    mouse_sgr: false,
                    bracketed_paste: Some(true),
                    extended_keys: Some(restore::ExtendedKeys::Level2),
                    focus_events: Some(false),
                },
                pending: b"\x1b[38;2;".to_vec(),
            }
        );
    }
}
