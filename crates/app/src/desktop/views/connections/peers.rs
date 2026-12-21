//! What the Connections pane and the navigation panel share about a
//! connection's row: its trailing word, what waits on the person, and how
//! much room the pane's header has.
use super::rules;
use super::*;
use crate::desktop::peer_inbox::{Selection, Summary};
use agent_interface_roster::profiles::peers as api;
use api::Direction;

/// How much room the pane has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Width {
    Wide,
    /// Under `connections_narrow`: the header folds to one line, rows keep
    /// the last part of their meta, and margins drop.
    Narrow,
}

impl Width {
    pub(super) fn of(width: f32) -> Self {
        if width < tokens().size.connections_narrow {
            Self::Narrow
        } else {
            Self::Wide
        }
    }
}

/// How a connection's header shows the two gates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Gates {
    /// Each gate's word, Incoming or Outgoing, beside its segments.
    Words,
    /// Only each gate's direction icon beside its segments; the word is
    /// its tooltip and accessible name.
    Icons,
    /// One button that opens both gates.
    Folded,
}

/// What a connection's header shows at its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HeaderFit {
    pub gates: Gates,
    /// The fingerprint and its copy button under the name; narrow, they
    /// move into More.
    pub fingerprint: bool,
}

// Widths in px, measured from the Linux check's 1280 px capture of a
// connected thread's header.
/// Left padding, the 28 px mark, a name allowance of 120 px (longer
/// names give way), the Connected tag (81 px) and the gaps between them.
const HEADER_NAMED: f32 = 20.0 + 28.0 + 10.0 + 120.0 + 10.0 + 81.0 + 10.0;
/// Both gates with their words, from the Incoming icon to the end of ⋯.
const HEADER_WORDS: f32 = 433.0;
/// The same without the two words and their 6 px gaps (52 and 53 px).
const HEADER_ICONS: f32 = HEADER_WORDS - (6.0 + 52.0) - (6.0 + 53.0);
/// The right padding.
const HEADER_END: f32 = 20.0;

/// The header's fit for a pane `pane` px wide: the widest gates that fit
/// beside the name on the page's column.
pub(super) fn header_fit(width: Width, pane: f32) -> HeaderFit {
    let t = tokens();
    let room = pane.min(t.size.grouped_width + 2.0 * t.space.s20);
    let fits = |controls: f32| room >= HEADER_NAMED + controls + HEADER_END;
    let gates = if width == Width::Narrow {
        Gates::Folded
    } else if fits(HEADER_WORDS) {
        Gates::Words
    } else if fits(HEADER_ICONS) {
        Gates::Icons
    } else {
        Gates::Folded
    };
    HeaderFit {
        gates,
        fingerprint: width != Width::Narrow,
    }
}

/// Set a pane's profile name and say whether it changed.
pub(super) fn place(profile_name: &mut Option<String>, name: Option<&str>) -> bool {
    let next = name.map(str::to_owned);
    let changed = *profile_name != next;
    *profile_name = next;
    changed
}

/// How a row's trailing word reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Badge {
    /// Waiting on the person: a review or a request.
    Waiting,
    Quiet,
    /// A refusal, such as a declined request.
    Failed,
}

/// One row of the list.
#[derive(Debug, PartialEq)]
pub(in crate::desktop) struct Entry {
    pub selection: Selection,
    pub name: Option<String>,
    pub peer_id: String,
    pub connected: bool,
    pub local_name: Option<String>,
    pub renamable: bool,
    pub badge: Option<(String, Badge)>,
    /// Whether it waits on the person: a review or a request, never a
    /// refusal, which only takes the attention colour.
    pub needs: bool,
}

/// Whether a connection named `name` with `peer_id` matches a filter: by
/// its shown name, its whole ID or its fingerprint, case ignored.
pub(super) fn matches(name: Option<&str>, peer_id: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    rules::display_name(name).to_lowercase().contains(&query)
        || peer_id.to_lowercase().contains(&query)
        || rules::fingerprint(peer_id).contains(&query)
}

/// The row the waiting count opens: the first that waits on the person
/// other than the one shown, else the one shown.
pub(super) fn next_waiting(rows: &[Entry], shown: Option<&Selection>) -> Option<Selection> {
    let waiting = || rows.iter().filter(|e| e.needs);
    waiting()
        .find(|e| Some(&e.selection) != shown)
        .or_else(|| waiting().next())
        .map(|e| e.selection.clone())
}

/// Navigation shortcuts prefer the live connection over its history.
/// Keep pending requests and reviews reachable even after pairing again.
pub(in crate::desktop) fn entries(summary: &Summary) -> Vec<Entry> {
    let overview = &summary.overview;
    let requests = overview
        .invitations
        .iter()
        .filter(|r| r.state != "accepted")
        .filter(|r| r.state == "pending" || !summary.is_connected(&r.peer_id))
        .map(|r| {
            let badge = match (r.direction, r.state.as_str()) {
                (Direction::Incoming, "pending") => ("request".to_owned(), Badge::Waiting),
                (Direction::Outgoing, "pending") => ("pending".to_owned(), Badge::Quiet),
                (Direction::Outgoing, "declined") => ("declined".to_owned(), Badge::Failed),
                (_, "expired") => match r.ended.as_ref().map(|e| e.reason) {
                    None | Some(api::RequestEndReason::Lapsed) => {
                        ("expired".to_owned(), Badge::Quiet)
                    }
                    Some(api::RequestEndReason::Superseded) => {
                        ("replaced".to_owned(), Badge::Quiet)
                    }
                    Some(api::RequestEndReason::Refused) => ("refused".to_owned(), Badge::Failed),
                    Some(api::RequestEndReason::Unknown) => ("ended".to_owned(), Badge::Quiet),
                },
                (_, state) => (state.replace('_', " "), Badge::Quiet),
            };
            Entry {
                selection: Selection::Request(r.request_id.clone()),
                name: r.name().map(str::to_owned),
                peer_id: r.peer_id.clone(),
                connected: false,
                local_name: r.local_name.clone(),
                renamable: r.direction == Direction::Outgoing && r.state == "pending",
                needs: badge.1 == Badge::Waiting,
                badge: Some(badge),
            }
        });
    let connections = overview.connections.iter().filter_map(|p| {
        let count = summary.count(&p.connection.generation);
        if p.state == "disconnected" && count == 0 && summary.is_connected(&p.connection.peer_id) {
            return None;
        }
        let badge = if count > 0 {
            Some((format!("{count} to review"), Badge::Waiting))
        } else if p.state == "connected" {
            None
        } else if p.state == "revocation_pending" {
            // A disconnect the relay refused for good is a refusal.
            let refused = p.revocation_failure.is_some();
            Some((
                "stopped".to_owned(),
                if refused { Badge::Failed } else { Badge::Quiet },
            ))
        } else if p.state == "disconnected" && p.disconnect_reason.is_some() {
            // An ending the service explains is one to notice.
            Some(("ended".to_owned(), Badge::Failed))
        } else {
            Some((p.state.replace('_', " "), Badge::Quiet))
        };
        Some(Entry {
            selection: Selection::Peer(p.connection.clone()),
            name: p.name().map(str::to_owned),
            peer_id: p.connection.peer_id.clone(),
            connected: p.state == "connected",
            local_name: p.local_name.clone(),
            renamable: p.state == "connected",
            badge,
            needs: count > 0,
        })
    });
    requests.chain(connections).collect()
}

pub(in crate::desktop) fn badge_color(badge: Badge) -> gpui::Rgba {
    let c = colors();
    match badge {
        Badge::Waiting => c.accent_text,
        Badge::Quiet => c.muted,
        Badge::Failed => c.attention_text,
    }
}

/// A connection row's trailing word in its badge's colour, after a dot when
/// it waits on the person: the panel's and the new pane's.
pub(in crate::desktop) fn badge(label: &str, badge: Badge) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .text_color(badge_color(badge)),
        &t.text.meta,
    )
    .when(badge == Badge::Waiting, |state| {
        state.child(ui::dot(c.accent))
    })
    .child(label.to_owned())
}

/// A connection's name colour: dimmer for an unnamed profile.
pub(in crate::desktop) fn name_color(name: Option<&str>) -> gpui::Rgba {
    let c = colors();
    if name.is_some_and(|n| !n.trim().is_empty()) {
        c.text
    } else {
        c.text_2
    }
}

/// A small bordered text button, such as Copy ID.
pub(super) fn small_button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .focus_visible(|el| {
                el.border(px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(px(t.size.icon_button))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .bg(c.field)
            .text_color(c.text_2)
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .hover(|el| el.bg(colors().hover)),
        &t.text.meta,
    )
    .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn peer(
        generation: &str,
        name: Option<&str>,
        state: &str,
        revocation_failure: Option<&str>,
        reason: Option<&str>,
    ) -> api::Peer {
        api::Peer {
            connection: api::Generation {
                peer_id: format!("v1:{generation:0>64}"),
                generation: generation.into(),
            },
            display_name: name.map(str::to_owned),
            state: state.into(),
            gates: api::Gates {
                incoming: api::Policy::Review,
                outgoing: api::Policy::Review,
            },
            revocation_failure: revocation_failure
                .map(|code| api::RevocationFailure { code: code.into() }),
            disconnect_reason: reason.map(|note| api::DisconnectReason {
                code: api::DisconnectCode::RelayForgot,
                note: note.into(),
            }),
            last_message_at: None,
            ended_at: None,
            ended_by: None,
            local_name: None,
        }
    }

    fn invitation(
        id: &str,
        state: &str,
        direction: Direction,
        name: Option<&str>,
    ) -> api::Invitation {
        api::Invitation {
            request_id: id.into(),
            peer_id: format!("v1:{id:0>64}"),
            display_name: name.map(str::to_owned),
            direction,
            expires_at: "2026-01-01T00:00:00Z".into(),
            state: state.into(),
            ended: None,
            generation: None,
            requested_at: None,
            answered_at: None,
            delivery: None,
            local_name: None,
        }
    }

    #[test]
    fn navigation_prefers_the_live_generation_by_full_id_and_keeps_pending_work() {
        let live = peer("1234", None, "connected", None, None);
        let mut old = peer("old", None, "disconnected", None, None);
        old.connection.peer_id = live.connection.peer_id.clone();
        let mut other = peer("other", None, "disconnected", None, None);
        other.connection.peer_id = format!("v1:0000{}1234", "f".repeat(56));
        let mut requests = vec![
            invitation("past", "declined", Direction::Outgoing, None),
            invitation("sent", "pending", Direction::Outgoing, None),
            invitation("received", "pending", Direction::Incoming, None),
        ];
        for request in &mut requests {
            request.peer_id = live.connection.peer_id.clone();
        }
        let overview = api::Overview {
            local_id: format!("v1:{}", "a".repeat(64)),
            connections: vec![old, live.clone(), other.clone()],
            invitations: requests,
            pending_reviews: 0,
            pending_share_reviews: 0,
            relay: None,
        };
        let summary = Summary::from_overview(overview);
        assert_eq!(summary.declined_outgoing(), 0);
        let rows = entries(&summary);
        assert_eq!(rows.len(), 4);
        assert!(rows[0].renamable && rows[1].needs);
        assert_eq!(rows[2].selection, Selection::Peer(live.connection));
        assert!(rows[2].renamable);
        assert_eq!(rows[3].selection, Selection::Peer(other.connection));
    }

    #[test]
    fn peer_entries_filter_accepted_invitations_flag_waiting_match_and_pick_next_waiting() {
        let mut overview = api::Overview {
            local_id: format!("v1:{}", "0".repeat(64)),
            connections: vec![
                peer("a1", Some("Alpha"), "connected", None, None),
                peer(
                    "b2",
                    Some("Beta"),
                    "revocation_pending",
                    Some("relay_denied"),
                    None,
                ),
                peer("d4", Some("Delta"), "disconnected", None, None),
            ],
            invitations: vec![
                invitation(
                    "req-in",
                    "pending",
                    Direction::Incoming,
                    Some("Incoming Peer"),
                ),
                invitation(
                    "req-out",
                    "pending",
                    Direction::Outgoing,
                    Some("Outgoing Peer"),
                ),
                invitation(
                    "req-dec",
                    "declined",
                    Direction::Outgoing,
                    Some("Declined Peer"),
                ),
                invitation(
                    "req-acc",
                    "accepted",
                    Direction::Incoming,
                    Some("Already Accepted"),
                ),
            ],
            pending_reviews: 1,
            pending_share_reviews: 0,
            relay: None,
        };
        let counts = HashMap::from([("a1".to_owned(), 1usize)]);
        let summary = Summary::with_counts(overview.clone(), counts.clone());

        let items = entries(&summary);
        // Accepted invitation is excluded; 3 non-accepted invitations + 3 connections remain.
        assert_eq!(items.len(), 6);
        assert!(
            items
                .iter()
                .all(|e| e.name.as_deref() != Some("Already Accepted"))
        );

        let entry_of = |sel: &Selection| items.iter().find(|e| &e.selection == sel).unwrap();
        let req_in = Selection::Request("req-in".into());
        let req_out = Selection::Request("req-out".into());
        let req_dec = Selection::Request("req-dec".into());
        let peer_a = Selection::Peer(overview.connections[0].connection.clone());
        let peer_b = Selection::Peer(overview.connections[1].connection.clone());
        let peer_d = Selection::Peer(overview.connections[2].connection.clone());

        assert!(entry_of(&req_out).renamable);
        assert!(entry_of(&peer_a).renamable);
        for closed in [&req_in, &req_dec, &peer_b, &peer_d] {
            assert!(!entry_of(closed).renamable);
        }
        assert!(entry_of(&req_in).needs);
        assert!(!entry_of(&req_out).needs);
        assert!(!entry_of(&req_dec).needs);
        assert!(entry_of(&peer_a).needs);
        assert!(!entry_of(&peer_b).needs);
        assert!(!entry_of(&peer_d).needs);

        // A filter searches the shown name, the full ID and the fingerprint, case ignored.
        let alpha = entry_of(&peer_a);
        let found = |query: &str| matches(alpha.name.as_deref(), &alpha.peer_id, query);
        assert!(found("ALP"));
        assert!(found(&alpha.peer_id[..10]));
        assert!(found(&rules::fingerprint(&alpha.peer_id)));
        assert!(!found("zzznomatch"));

        // next_waiting prefers another waiting item over `shown`, falling back to `shown` when it is the only one.
        assert_eq!(next_waiting(&items, Some(&req_in)), Some(peer_a.clone()));
        assert_eq!(next_waiting(&items, Some(&peer_a)), Some(req_in.clone()));
        overview.invitations.clear();
        let single_waiting = entries(&Summary::with_counts(overview, counts));
        assert_eq!(next_waiting(&single_waiting, Some(&peer_a)), Some(peer_a));
    }

    #[test]
    fn place_says_whether_the_profile_name_changed() {
        let mut name = None;
        assert!(place(&mut name, Some("Work")));
        assert_eq!(name.as_deref(), Some("Work"));
        assert!(!place(&mut name, Some("Work")));
        assert!(place(&mut name, None));
    }
}
